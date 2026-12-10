//! JNI-bro til Android-appen.
//!
//! Overblikket genbruges direkte fra `aula-cli` (samme kildefil), så
//! desktop og Android altid viser det samme. Alle funktioner returnerer JSON,
//! så Kotlin-siden kun skal håndtere strenge.
//!
//! Tokens gemmes IKKE af Rust: Kotlin giver token-JSON ind og får den
//! (evt. fornyede) token-JSON tilbage, og krypterer den med Android Keystore.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use aula_api::auth::{self, AuthLevel, AuthorizeParams, LoginData, OidcEndpoints, PkceChallenge};
use aula_api::client::{AulaClient, AulaClientConfig, Environment};
use aula_api::session::{Session, SessionConfig};
use aula_api::token_store::TokenStore;
use serde_json::{json, Value};

// Delt kode fra aula-cli. overview.rs forventer `crate::output` og
// `crate::session_util`, så de stilles til rådighed her.
#[allow(dead_code)]
#[path = "../../../aula/aula-cli/src/output.rs"]
mod output;
#[allow(dead_code)]
#[path = "../../../aula/aula-cli/src/commands/overview.rs"]
pub mod overview;
#[allow(dead_code)]
mod session_util {
    pub fn build_session(_env: Option<&str>) -> aula_api::session::Session {
        unreachable!("bruges kun af CLI'en")
    }
}

const API_VERSION: u32 = 25;
const LEVEL: AuthLevel = AuthLevel::Level3;

fn runtime() -> &'static tokio::runtime::Runtime {
    static RT: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    RT.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("tokio runtime")
    })
}

// ---------------------------------------------------------------------------
// Ren Rust-API (testbar uden JNI)
// ---------------------------------------------------------------------------

/// Start MitID-login: giver URL til WebView + state/verifier som Kotlin gemmer.
pub fn start_login() -> Value {
    let endpoints = OidcEndpoints::for_environment(&Environment::Production);
    let pkce = PkceChallenge::generate();
    let state = auth::generate_state();
    let url = auth::build_authorize_url(
        &endpoints,
        &AuthorizeParams {
            auth_level: LEVEL,
            code_challenge: pkce.code_challenge.clone(),
            state: state.clone(),
            redirect_uri: None,
        },
    );
    json!({
        "url": url.to_string(),
        "redirect": auth::redirect_uri(),
        "state": state,
        "verifier": pkce.code_verifier,
    })
}

/// Byt redirect-URL'en (med `code`) til tokens. Returnerer token-JSON.
pub async fn finish_login(redirect_url: &str, state: &str, verifier: &str) -> Value {
    let res: Result<String, String> = async {
        let url = url::Url::parse(redirect_url).map_err(|e| format!("ugyldig redirect: {e}"))?;
        let code = auth::extract_code_from_redirect(&url, Some(state)).map_err(|e| e.to_string())?;
        let endpoints = OidcEndpoints::for_environment(&Environment::Production);
        let http = reqwest::Client::new();
        let tok = auth::exchange_code(&http, &endpoints, LEVEL, &code, verifier, None)
            .await
            .map_err(|e| format!("login fejlede: {e}"))?;
        let data = LoginData::from_token_response(tok, LEVEL);
        serde_json::to_string(&data).map_err(|e| e.to_string())
    }
    .await;
    match res {
        Ok(tokens) => json!({ "ok": true, "tokens": tokens }),
        Err(e) => json!({ "ok": false, "error": e }),
    }
}

/// Hent data og byg HTML. `work_dir` er en privat mappe, hvor token-filen
/// ligger midlertidigt, mens sessionen kører; den slettes bagefter.
pub async fn build_overview(work_dir: &Path, tokens_json: &str, config_yaml: &str) -> Value {
    let cfg = match overview::parse_config(config_yaml) {
        Ok(c) => c,
        Err(e) => return json!({ "ok": false, "needLogin": false, "error": e }),
    };
    if tokens_json.trim().is_empty() {
        return json!({ "ok": false, "needLogin": true, "error": "ikke logget ind" });
    }

    let dir: PathBuf = work_dir.join("session");
    let store = TokenStore::new(&dir);
    let result = run_session(&store, tokens_json, &cfg).await;
    // Læs evt. fornyede tokens og ryd op uanset udfald.
    let new_tokens = std::fs::read_to_string(dir.join("tokens.json")).ok();
    let _ = std::fs::remove_dir_all(&dir);

    let mut out = match result {
        Ok(g) => json!({ "ok": true, "html": g.html, "warnings": g.warnings }),
        Err((need_login, e)) => json!({ "ok": false, "needLogin": need_login, "error": e }),
    };
    if let Some(t) = new_tokens {
        out["tokens"] = Value::String(t);
    }
    out
}

async fn run_session(
    store: &TokenStore,
    tokens_json: &str,
    cfg: &overview::OverviewConfig,
) -> Result<overview::Generated, (bool, String)> {
    let data: LoginData = serde_json::from_str(tokens_json)
        .map_err(|_| (true, "gemte tokens er ugyldige".to_string()))?;
    store.save(&data).map_err(|e| (false, e.to_string()))?;

    let client = AulaClient::with_config(AulaClientConfig {
        environment: Environment::Production,
        api_version: API_VERSION,
    })
    .map_err(|e| (false, e.to_string()))?;
    let mut session =
        Session::new(client, store.clone(), SessionConfig::default()).map_err(|e| (false, e.to_string()))?;

    // Som Aula-appen: forny access-token med refresh-token. Fejler det, kræves MitID.
    if let Err(e) = session.ensure_valid_token().await {
        return Err((true, format!("login udløbet: {e}")));
    }
    if let Err(e) = session.ensure_context_initialized().await {
        let msg = e.to_string();
        let auth = matches!(e, aula_api::error::AulaError::Auth { .. })
            || msg.contains("401")
            || msg.to_lowercase().contains("token");
        return Err((auth, format!("kunne ikke initialisere session: {msg}")));
    }
    overview::generate(&mut session, cfg, None).await.map_err(|e| (false, e))
}

// ---------------------------------------------------------------------------
// JNI
// ---------------------------------------------------------------------------

mod jni_api {
    use super::*;
    use jni::objects::{JClass, JString};
    use jni::sys::jstring;
    use jni::JNIEnv;

    fn s(env: &mut JNIEnv, v: &JString) -> String {
        env.get_string(v).map(|x| x.into()).unwrap_or_default()
    }

    fn ret(env: &mut JNIEnv, v: Value) -> jstring {
        env.new_string(v.to_string())
            .map(|x| x.into_raw())
            .unwrap_or(std::ptr::null_mut())
    }

    fn guarded<F: FnOnce() -> Value + std::panic::UnwindSafe>(f: F) -> Value {
        std::panic::catch_unwind(f).unwrap_or_else(|p| {
            let msg = p
                .downcast_ref::<String>()
                .cloned()
                .or_else(|| p.downcast_ref::<&str>().map(|s| s.to_string()))
                .unwrap_or_else(|| "ukendt fejl".into());
            json!({ "ok": false, "needLogin": false, "error": format!("intern fejl: {msg}") })
        })
    }

    #[no_mangle]
    pub extern "system" fn Java_dk_aulaoverblik_app_Native_startLogin(
        mut env: JNIEnv,
        _c: JClass,
    ) -> jstring {
        let v = guarded(start_login);
        ret(&mut env, v)
    }

    #[no_mangle]
    pub extern "system" fn Java_dk_aulaoverblik_app_Native_finishLogin(
        mut env: JNIEnv,
        _c: JClass,
        redirect: JString,
        state: JString,
        verifier: JString,
    ) -> jstring {
        let (r, st, ve) = (s(&mut env, &redirect), s(&mut env, &state), s(&mut env, &verifier));
        let v = guarded(move || runtime().block_on(finish_login(&r, &st, &ve)));
        ret(&mut env, v)
    }

    #[no_mangle]
    pub extern "system" fn Java_dk_aulaoverblik_app_Native_buildOverview(
        mut env: JNIEnv,
        _c: JClass,
        work_dir: JString,
        tokens: JString,
        config: JString,
    ) -> jstring {
        let (w, t, c) = (s(&mut env, &work_dir), s(&mut env, &tokens), s(&mut env, &config));
        let v = guarded(move || runtime().block_on(build_overview(Path::new(&w), &t, &c)));
        ret(&mut env, v)
    }

    #[no_mangle]
    pub extern "system" fn Java_dk_aulaoverblik_app_Native_demo(mut env: JNIEnv, _c: JClass) -> jstring {
        let v = guarded(|| json!({ "ok": true, "html": overview::demo_html(None), "warnings": [] }));
        ret(&mut env, v)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn login_url_has_pkce_and_state() {
        let v = start_login();
        let url = v["url"].as_str().unwrap();
        assert!(url.contains("code_challenge="));
        assert!(url.contains(&format!("state={}", v["state"].as_str().unwrap())));
        assert!(url.contains("aula-sensitive"));
    }

    #[test]
    fn missing_tokens_means_login() {
        let tmp = std::env::temp_dir().join("aula-android-test");
        let v = runtime().block_on(build_overview(&tmp, "", ""));
        assert_eq!(v["ok"], false);
        assert_eq!(v["needLogin"], true);
    }

    #[test]
    fn demo_renders() {
        assert!(overview::demo_html(None).contains("Husk"));
    }
}
