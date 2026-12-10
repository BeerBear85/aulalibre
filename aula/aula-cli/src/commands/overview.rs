//! `aula overview` -- 5-dages overblik per barn som HTML.
//!
//! Samler for de næste N skoledage (man-fre):
//! - Kalenderbegivenheder (ture, arrangementer, lektioner m.m.)
//! - Beskeder og opslag ("Overblik") fra de seneste dage
//! - Ugeplan/lektier fra Min Uddannelse-widget (ugebrev)
//! - Skolemad fra Pay4it-widget (bestilte retter)
//!
//! Alt personligt (navne, widget-ID'er, nøgleord) ligger i en YAML-fil,
//! som er gitignored. Se `overview.example.yaml` i repo-roden.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::PathBuf;

use chrono::{Datelike, Duration, Local, NaiveDate, TimeZone as _, Weekday};
use clap::Args;
use serde::Deserialize;

use aula_api::models::calendar::{EventSimpleDto, GetEventsParameters};
use aula_api::models::messaging::{GetThreadListArguments, MessageThreadSubscription};
use aula_api::models::posts::{GetPostApiParameters, PostApiDto};
use aula_api::services::{calendar, messaging, posts, widget};
use aula_api::session::Session;

use crate::output::strip_html_tags;
use crate::session_util::build_session;

// ---------------------------------------------------------------------------
// CLI
// ---------------------------------------------------------------------------

/// Byg et HTML-overblik over de næste skoledage per barn.
#[derive(Debug, Args)]
pub struct OverviewCommand {
    /// Sti til YAML-konfiguration.
    #[arg(long, short, default_value = "overview.yaml")]
    config: PathBuf,
    /// Sti til HTML-output. Overskriver `output` i konfigurationen.
    #[arg(long, short)]
    out: Option<PathBuf>,
    /// Antal skoledage. Overskriver `days` i konfigurationen.
    #[arg(long)]
    days: Option<usize>,
    /// Vis Aula-widgets (ID og navn) og afslut. Brug det til at udfylde konfigurationen.
    #[arg(long)]
    list_widgets: bool,
}

// ---------------------------------------------------------------------------
// Config
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize, Default)]
#[serde(default)]
pub struct OverviewConfig {
    /// Børn der skal med. Tom liste = alle børn fra Aula.
    children: Vec<ChildConfig>,
    days: Option<usize>,
    output: Option<PathBuf>,
    /// Hvor mange dage tilbage beskeder/opslag skal med.
    lookback_days: Option<i64>,
    /// Nøgleord der fremhæver beskeder/opslag (fx "tur", "udflugt").
    keywords: Vec<String>,
    /// Vis kun beskeder/opslag der matcher et nøgleord.
    only_keyword_matches: bool,
    ugeplan: Option<UgeplanConfig>,
    skolemad: Option<SkolemadConfig>,
}

#[derive(Debug, Deserialize, Clone)]
struct ChildConfig {
    /// Fornavn som i Aula (bruges til at matche).
    name: String,
    /// Valgfrit visningsnavn i overblikket.
    display_name: Option<String>,
}

#[derive(Debug, Deserialize)]
struct UgeplanConfig {
    widget_id: String,
    #[serde(default = "default_mu_api")]
    api_url: String,
}

#[derive(Debug, Deserialize)]
struct SkolemadConfig {
    widget_id: String,
    api_url: String,
}

fn default_mu_api() -> String {
    "https://api.minuddannelse.net/aula".to_string()
}

fn load_config(path: &PathBuf) -> OverviewConfig {
    match std::fs::read_to_string(path) {
        Ok(s) => match serde_yaml::from_str(&s) {
            Ok(c) => c,
            Err(e) => {
                eprintln!("fejl: kunne ikke læse {}: {e}", path.display());
                std::process::exit(1);
            }
        },
        Err(_) => {
            eprintln!(
                "advarsel: {} findes ikke, bruger standardindstillinger (kopiér overview.example.yaml)",
                path.display()
            );
            OverviewConfig::default()
        }
    }
}

// ---------------------------------------------------------------------------
// Model for the report
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct Child {
    first_name: String,
    display: String,
    inst_profile_id: Option<i64>,
    user_id: Option<String>,
}

#[derive(Debug, Default)]
struct ChildReport {
    events: BTreeMap<NaiveDate, Vec<EventItem>>,
    meals: BTreeMap<NaiveDate, Option<String>>,
    ugeplan: Vec<(String, String)>, // (uge, tekst)
    messages: Vec<Item>,
    posts: Vec<Item>,
}

#[derive(Debug, Clone)]
struct EventItem {
    time: String,
    title: String,
    kind: String,
}

#[derive(Debug, Clone)]
struct Item {
    date: String,
    title: String,
    text: String,
    hit: bool,
}

// ---------------------------------------------------------------------------
// Date helpers
// ---------------------------------------------------------------------------

/// De næste `n` hverdage fra og med `from`.
pub fn school_days(from: NaiveDate, n: usize) -> Vec<NaiveDate> {
    let mut out = Vec::with_capacity(n);
    let mut d = from;
    while out.len() < n {
        if !matches!(d.weekday(), Weekday::Sat | Weekday::Sun) {
            out.push(d);
        }
        d += Duration::days(1);
    }
    out
}

fn iso_week(d: NaiveDate) -> String {
    let w = d.iso_week();
    format!("{}-W{:02}", w.year(), w.week())
}

fn monday_of(d: NaiveDate) -> NaiveDate {
    d - Duration::days(d.weekday().num_days_from_monday() as i64)
}

fn parse_date(s: &str) -> Option<NaiveDate> {
    s.get(..10)
        .and_then(|p| NaiveDate::parse_from_str(p, "%Y-%m-%d").ok())
}

fn weekday_da(d: NaiveDate) -> &'static str {
    match d.weekday() {
        Weekday::Mon => "Mandag",
        Weekday::Tue => "Tirsdag",
        Weekday::Wed => "Onsdag",
        Weekday::Thu => "Torsdag",
        Weekday::Fri => "Fredag",
        Weekday::Sat => "Lørdag",
        Weekday::Sun => "Søndag",
    }
}

fn first_word(s: &str) -> String {
    s.split_whitespace().next().unwrap_or("").to_lowercase()
}

fn matches_keywords(text: &str, keywords: &[String]) -> bool {
    let t = text.to_lowercase();
    keywords.iter().any(|k| t.contains(&k.to_lowercase()))
}

/// HTML -> læsbar tekst med linjeskift bevaret.
pub fn html_to_text(html: &str) -> String {
    let mut s = html.to_string();
    for tag in ["<br>", "<br/>", "<br />", "</p>", "</li>", "</div>", "</h1>", "</h2>", "</h3>", "</tr>"] {
        s = s.replace(tag, &format!("{tag}\n"));
        s = s.replace(&tag.to_uppercase(), &format!("{tag}\n"));
    }
    s = s.replace("<li>", "• ");
    let text = strip_html_tags(&s);
    let mut out = String::new();
    let mut blank = 0;
    for line in text.lines() {
        let l = line.trim();
        if l.is_empty() {
            blank += 1;
            if blank == 1 && !out.is_empty() {
                out.push('\n');
            }
        } else {
            blank = 0;
            out.push_str(l);
            out.push('\n');
        }
    }
    out.trim().to_string()
}

pub fn esc(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

// ---------------------------------------------------------------------------
// Handler
// ---------------------------------------------------------------------------

pub async fn handle(cmd: &OverviewCommand, env_override: Option<&str>) {
    let cfg = load_config(&cmd.config);
    let n_days = cmd.days.or(cfg.days).unwrap_or(5);
    let out_path = cmd
        .out
        .clone()
        .or(cfg.output.clone())
        .unwrap_or_else(|| PathBuf::from("overblik.html"));
    let lookback = cfg.lookback_days.unwrap_or(7);

    let today = Local::now().date_naive();
    let days = school_days(today, n_days);
    let (first, last) = (days[0], *days.last().unwrap());

    let mut session = build_session(env_override);
    if let Err(e) = session.ensure_context_initialized().await {
        eprintln!("fejl: kunne ikke initialisere session: {e}");
        eprintln!("Log ind igen med: aula auth login --manual");
        std::process::exit(1);
    }

    if cmd.list_widgets {
        list_widgets(&mut session).await;
        return;
    }

    let children = resolve_children(&session, &cfg);
    if children.is_empty() {
        eprintln!("fejl: ingen børn fundet i Aula-profilen (tjek 'children' i konfigurationen)");
        std::process::exit(1);
    }

    let mut reports: Vec<ChildReport> = children.iter().map(|_| ChildReport::default()).collect();
    let mut shared = ChildReport::default();
    let mut warnings: Vec<String> = Vec::new();

    // -- Kalender ------------------------------------------------------------
    let params = GetEventsParameters {
        inst_profile_ids: Some(session.all_institution_profile_ids()),
        resource_ids: None,
        start: Some(first.to_string()),
        end: Some((last + Duration::days(1)).to_string()),
        specific_types: None,
        school_calendar_institution_codes: None,
    };
    match calendar::get_events(&mut session, &params).await {
        Ok(events) => assign_events(&events, &children, &mut reports, &mut shared, &days),
        Err(e) => warnings.push(format!("Kalender: {e}")),
    }

    // -- Beskeder ------------------------------------------------------------
    let since = today - Duration::days(lookback);
    let args = GetThreadListArguments {
        folder_id: None,
        filter_type: None,
        sort_type: None,
        sort_order: None,
        page: Some(0),
        thread_ids: None,
        mail_box_owner_type: None,
        mail_box_owners: None,
        active_children: None,
    };
    match messaging::get_thread_list(&mut session, &args).await {
        Ok(list) => {
            for t in list.threads.unwrap_or_default() {
                if let Some(item) = thread_item(&t, since, &cfg) {
                    let targets = thread_children(&t, &children);
                    push_item(targets, item, &mut reports, &mut shared, |r| &mut r.messages);
                }
            }
        }
        Err(e) => warnings.push(format!("Beskeder: {e}")),
    }

    // -- Opslag (Overblik) ---------------------------------------------------
    let pparams = GetPostApiParameters {
        parent: Some("profile".to_string()),
        group_id: None,
        is_important: None,
        creator_portal_role: None,
        institution_profile_ids: Some(session.all_institution_profile_ids()),
        related_institutions: None,
        own_post: false,
        is_unread: false,
        is_bookmarked: false,
        limit: Some(30),
        index: Some(0),
    };
    match posts::get_posts(&mut session, &pparams).await {
        Ok(res) => {
            for p in res.posts.unwrap_or_default() {
                if let Some(item) = post_item(&p, since, &cfg) {
                    let targets = post_children(&p, &children);
                    push_item(targets, item, &mut reports, &mut shared, |r| &mut r.posts);
                }
            }
        }
        Err(e) => warnings.push(format!("Opslag: {e}")),
    }

    // -- Ugeplan (Min Uddannelse) -------------------------------------------
    if let Some(ref ug) = cfg.ugeplan {
        let mut weeks: Vec<NaiveDate> = days.iter().map(|d| monday_of(*d)).collect();
        weeks.dedup();
        if let Err(e) = fetch_ugeplan(&mut session, ug, &weeks, &children, &mut reports).await {
            warnings.push(format!("Ugeplan: {e}"));
        }
    }

    // -- Skolemad (Pay4it) ---------------------------------------------------
    if let Some(ref sm) = cfg.skolemad {
        let mut weeks: Vec<NaiveDate> = days.iter().map(|d| monday_of(*d)).collect();
        weeks.dedup();
        if let Err(e) = fetch_skolemad(&mut session, sm, &weeks, &children, &mut reports).await {
            warnings.push(format!("Skolemad: {e}"));
        }
    }

    let html = render_html(&children, &reports, &shared, &days, &warnings, &cfg);
    if let Err(e) = std::fs::write(&out_path, html) {
        eprintln!("fejl: kunne ikke skrive {}: {e}", out_path.display());
        std::process::exit(1);
    }
    for w in &warnings {
        eprintln!("advarsel: {w}");
    }
    println!("Overblik skrevet til {}", out_path.display());
}

async fn list_widgets(session: &mut Session) {
    let v: serde_json::Value = match session
        .get("?method=profiles.getProfileContext&portalrole=guardian")
        .await
    {
        Ok(v) => v,
        Err(e) => {
            eprintln!("fejl: {e}");
            std::process::exit(1);
        }
    };
    let root = v.get("data").unwrap_or(&v);
    let list = root
        .pointer("/pageConfiguration/widgetConfigurations")
        .and_then(|x| x.as_array());
    match list {
        Some(ws) => {
            for w in ws {
                let id = w.pointer("/widget/widgetId").map(|x| x.to_string()).unwrap_or_default();
                let name = w.pointer("/widget/name").and_then(|x| x.as_str()).unwrap_or("");
                println!("{:<8} {}", id.trim_matches('"'), name);
            }
        }
        None => println!("Ingen widgets fundet i profilkonteksten."),
    }
}

// ---------------------------------------------------------------------------
// Children
// ---------------------------------------------------------------------------

fn resolve_children(session: &Session, cfg: &OverviewConfig) -> Vec<Child> {
    let mut all = Vec::new();
    if let Some(pd) = session.profile_data() {
        for p in &pd.profiles {
            for c in p.children.as_deref().unwrap_or_default() {
                let name = c.name.clone().unwrap_or_default();
                let first = c
                    .institution_profile
                    .as_ref()
                    .and_then(|ip| ip.first_name.clone())
                    .unwrap_or_else(|| name.split_whitespace().next().unwrap_or("").to_string());
                if all.iter().any(|x: &Child| x.user_id == c.user_id && c.user_id.is_some()) {
                    continue;
                }
                all.push(Child {
                    display: first.clone(),
                    first_name: first,
                    inst_profile_id: c.institution_profile.as_ref().and_then(|ip| ip.id),
                    user_id: c.user_id.clone(),
                });
            }
        }
    }
    if cfg.children.is_empty() {
        return all;
    }
    cfg.children
        .iter()
        .filter_map(|cc| {
            let found = all
                .iter()
                .find(|c| c.first_name.to_lowercase() == cc.name.to_lowercase());
            if found.is_none() {
                eprintln!("advarsel: barnet '{}' blev ikke fundet i Aula", cc.name);
            }
            found.map(|c| Child {
                display: cc.display_name.clone().unwrap_or_else(|| c.first_name.clone()),
                ..c.clone()
            })
        })
        .collect()
}

fn child_index_by_name(children: &[Child], name: &str) -> Option<usize> {
    let fw = first_word(name);
    children
        .iter()
        .position(|c| first_word(&c.first_name) == fw)
}

fn push_item(
    targets: Vec<usize>,
    item: Item,
    reports: &mut [ChildReport],
    shared: &mut ChildReport,
    field: impl Fn(&mut ChildReport) -> &mut Vec<Item>,
) {
    if targets.is_empty() {
        field(shared).push(item);
    } else {
        for i in targets {
            field(&mut reports[i]).push(item.clone());
        }
    }
}

// ---------------------------------------------------------------------------
// Calendar
// ---------------------------------------------------------------------------

fn assign_events(
    events: &[EventSimpleDto],
    children: &[Child],
    reports: &mut [ChildReport],
    shared: &mut ChildReport,
    days: &[NaiveDate],
) {
    for ev in events {
        if ev.is_deleted {
            continue;
        }
        let Some(start) = ev.start_date_time.as_deref().and_then(parse_date) else {
            continue;
        };
        let end = ev
            .end_date_time
            .as_deref()
            .and_then(parse_date)
            .unwrap_or(start);
        let time = if ev.all_day.unwrap_or(false) {
            "Hele dagen".to_string()
        } else {
            let t = |s: Option<&str>| s.and_then(|s| s.get(11..16)).unwrap_or("").to_string();
            format!("{}–{}", t(ev.start_date_time.as_deref()), t(ev.end_date_time.as_deref()))
        };
        let item = EventItem {
            time,
            title: ev.title.clone().unwrap_or_else(|| "(uden titel)".into()),
            kind: event_kind_da(ev.event_type.as_deref().unwrap_or("")),
        };
        let belongs = ev.belongs_to_profiles.clone().unwrap_or_default();
        let targets: Vec<usize> = children
            .iter()
            .enumerate()
            .filter(|(_, c)| c.inst_profile_id.is_some_and(|id| belongs.contains(&id)))
            .map(|(i, _)| i)
            .collect();
        for d in days.iter().filter(|d| **d >= start && **d <= end) {
            if targets.is_empty() {
                shared.events.entry(*d).or_default().push(item.clone());
            } else {
                for &i in &targets {
                    reports[i].events.entry(*d).or_default().push(item.clone());
                }
            }
        }
    }
    for r in reports.iter_mut().chain(std::iter::once(shared)) {
        for v in r.events.values_mut() {
            v.sort_by(|a, b| a.time.cmp(&b.time));
        }
    }
}

fn event_kind_da(t: &str) -> String {
    match t.to_lowercase().as_str() {
        "lesson" => "Lektion",
        "excursion" => "Tur",
        "schoolholiday" | "holiday" => "Ferie/fri",
        "presenceholiday" => "Fri",
        "parentalmeeting" => "Forældremøde",
        "schoolhomemeeting" => "Skole-hjem",
        "event" => "Begivenhed",
        "birthday" => "Fødselsdag",
        "other" => "Andet",
        "" => "",
        other => return other.to_string(),
    }
    .to_string()
}

// ---------------------------------------------------------------------------
// Messages / posts
// ---------------------------------------------------------------------------

fn thread_item(t: &MessageThreadSubscription, since: NaiveDate, cfg: &OverviewConfig) -> Option<Item> {
    let lm = t.latest_message.as_ref()?;
    let date = lm.send_date_time.as_deref().and_then(parse_date)?;
    if date < since {
        return None;
    }
    let title = t.subject.clone().unwrap_or_default();
    let text = lm
        .text
        .as_ref()
        .and_then(|x| x.html.as_deref())
        .map(html_to_text)
        .unwrap_or_default();
    let hit = matches_keywords(&format!("{title} {text}"), &cfg.keywords);
    if cfg.only_keyword_matches && !hit {
        return None;
    }
    Some(Item { date: date.to_string(), title, text, hit })
}

fn thread_children(t: &MessageThreadSubscription, children: &[Child]) -> Vec<usize> {
    let mut v = Vec::new();
    for rc in t.regarding_children.as_deref().unwrap_or_default() {
        if let Some(i) = rc.display_name.as_deref().and_then(|n| child_index_by_name(children, n)) {
            if !v.contains(&i) {
                v.push(i);
            }
        }
    }
    v
}

fn post_item(p: &PostApiDto, since: NaiveDate, cfg: &OverviewConfig) -> Option<Item> {
    let date = p
        .publish_at
        .as_deref()
        .or(p.time_stamp.as_deref())
        .and_then(parse_date)?;
    if date < since {
        return None;
    }
    let title = p.title.clone().unwrap_or_default();
    let text = p
        .content
        .as_ref()
        .and_then(|x| x.html.as_deref())
        .map(html_to_text)
        .unwrap_or_default();
    let hit = p.is_important || matches_keywords(&format!("{title} {text}"), &cfg.keywords);
    if cfg.only_keyword_matches && !hit {
        return None;
    }
    Some(Item { date: date.to_string(), title, text, hit })
}

fn post_children(_p: &PostApiDto, _children: &[Child]) -> Vec<usize> {
    // Opslag er typisk delt med en gruppe/klasse, ikke et bestemt barn.
    // De vises derfor fælles.
    Vec::new()
}

// ---------------------------------------------------------------------------
// Widgets
// ---------------------------------------------------------------------------

async fn widget_token(session: &mut Session, widget_id: &str) -> Result<String, String> {
    let v = widget::get_aula_token(session, widget_id)
        .await
        .map_err(|e| format!("kunne ikke hente token for widget {widget_id}: {e}"))?;
    let tok = match &v {
        serde_json::Value::String(s) => Some(s.clone()),
        serde_json::Value::Object(o) => o
            .get("token")
            .or_else(|| o.get("data"))
            .and_then(|x| x.as_str())
            .map(String::from),
        _ => None,
    };
    tok.map(|t| t.trim_start_matches("Bearer ").to_string())
        .ok_or_else(|| format!("uventet token-svar for widget {widget_id}"))
}

fn http() -> reqwest::Client {
    reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(20))
        .build()
        .expect("http client")
}

async fn guardian_user_id(session: &mut Session) -> Result<String, String> {
    let v: serde_json::Value = session
        .get("?method=profiles.getProfileContext&portalrole=guardian")
        .await
        .map_err(|e| format!("profilkontekst: {e}"))?;
    let uid = v.get("userId").or_else(|| v.get("data").and_then(|d| d.get("userId")));
    match uid {
        Some(serde_json::Value::String(s)) => Ok(s.clone()),
        Some(serde_json::Value::Number(n)) => Ok(n.to_string()),
        _ => Err("fandt ikke forælderens userId".into()),
    }
}

async fn fetch_ugeplan(
    session: &mut Session,
    cfg: &UgeplanConfig,
    weeks: &[NaiveDate],
    children: &[Child],
    reports: &mut [ChildReport],
) -> Result<(), String> {
    let token = widget_token(session, &cfg.widget_id).await?;
    let guardian = guardian_user_id(session).await?;
    let child_ids: Vec<String> = children.iter().filter_map(|c| c.user_id.clone()).collect();
    let client = http();
    // "Ugeplan forældre" (widget 0004) leveres af Meebook, ikke Min Uddannelse.
    if cfg.api_url.contains("meebook") {
        return fetch_meebook(&client, &cfg.api_url, &token, &guardian, &child_ids, weeks, children, reports).await;
    }
    for monday in weeks {
        let week = iso_week(*monday);
        let url = format!(
            "{}/ugebrev?assuranceLevel=2&childFilter={}&currentWeekNumber={}&isMobileApp=false&placement=narrow&sessionUUID={}&userProfile=guardian",
            cfg.api_url.trim_end_matches('/'),
            child_ids.join(","),
            week,
            guardian
        );
        let resp = client
            .get(&url)
            .bearer_auth(&token)
            .header("accept", "application/json")
            .send()
            .await
            .map_err(|e| e.to_string())?;
        if !resp.status().is_success() {
            return Err(format!("HTTP {} for uge {week}", resp.status()));
        }
        let v: serde_json::Value = resp.json().await.map_err(|e| e.to_string())?;
        for person in v.get("personer").and_then(|p| p.as_array()).into_iter().flatten() {
            let name = person.get("navn").and_then(|n| n.as_str()).unwrap_or("");
            let Some(i) = child_index_by_name(children, name) else { continue };
            for inst in person.get("institutioner").and_then(|x| x.as_array()).into_iter().flatten() {
                for ub in inst.get("ugebreve").and_then(|x| x.as_array()).into_iter().flatten() {
                    if let Some(html) = ub.get("indhold").and_then(|x| x.as_str()) {
                        let text = html_to_text(html);
                        if !text.is_empty() {
                            reports[i].ugeplan.push((week.clone(), text));
                        }
                    }
                }
            }
        }
    }
    Ok(())
}

/// Meebook-ugeplan: `[{"name":"..","weekPlan":[{"date":"..","tasks":[{"pill":"..","content":"<html>"}]}]}]`.
#[allow(clippy::too_many_arguments)]
async fn fetch_meebook(
    client: &reqwest::Client,
    api_url: &str,
    token: &str,
    guardian: &str,
    child_ids: &[String],
    weeks: &[NaiveDate],
    children: &[Child],
    reports: &mut [ChildReport],
) -> Result<(), String> {
    let filter: String = child_ids.iter().map(|c| format!("&childFilter[]={c}")).collect();
    for monday in weeks {
        let week = iso_week(*monday);
        let url = format!(
            "{}/relatedweekplan/all?currentWeekNumber={}&userProfile=guardian{}",
            api_url.trim_end_matches('/'),
            week,
            filter
        );
        let resp = client
            .get(&url)
            .header("Authorization", token)
            .header("accept", "application/json")
            .header("sessionUUID", guardian)
            .header("X-Version", "1.0")
            .send()
            .await
            .map_err(|e| e.to_string())?;
        if !resp.status().is_success() {
            return Err(format!("Meebook HTTP {} for uge {week}", resp.status()));
        }
        let v: serde_json::Value = resp.json().await.map_err(|e| e.to_string())?;
        for (name, text) in parse_meebook(&v) {
            if let Some(i) = child_index_by_name(children, &name) {
                reports[i].ugeplan.push((week.clone(), text));
            }
        }
    }
    Ok(())
}

/// Saml Meebook-svaret til én tekst per barn (dato som overskrift, én linje per opgave).
pub fn parse_meebook(v: &serde_json::Value) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for person in v.as_array().into_iter().flatten() {
        let name = person.get("name").and_then(|n| n.as_str()).unwrap_or("").to_string();
        let mut lines = Vec::new();
        for day in person.get("weekPlan").and_then(|x| x.as_array()).into_iter().flatten() {
            let date = day.get("date").and_then(|x| x.as_str()).unwrap_or("");
            let mut first = true;
            for task in day.get("tasks").and_then(|x| x.as_array()).into_iter().flatten() {
                let content = task.get("content").and_then(|x| x.as_str()).map(html_to_text).unwrap_or_default();
                if content.is_empty() {
                    continue;
                }
                if first {
                    lines.push(format!("\n{date}"));
                    first = false;
                }
                match task.get("pill").and_then(|x| x.as_str()).filter(|p| !p.is_empty()) {
                    Some(pill) => lines.push(format!("• {pill}: {content}")),
                    None => lines.push(format!("• {content}")),
                }
            }
        }
        if !lines.is_empty() {
            out.push((name, lines.join("\n").trim().to_string()));
        }
    }
    out
}

async fn fetch_skolemad(
    session: &mut Session,
    cfg: &SkolemadConfig,
    weeks: &[NaiveDate],
    children: &[Child],
    reports: &mut [ChildReport],
) -> Result<(), String> {
    let token = widget_token(session, &cfg.widget_id).await?;
    let child_ids: Vec<String> = children.iter().filter_map(|c| c.user_id.clone()).collect();
    let client = http();
    for monday in weeks {
        let date = Local
            .from_local_datetime(&monday.and_hms_opt(0, 0, 0).unwrap())
            .single()
            .map(|d| d.to_rfc3339())
            .unwrap_or_else(|| format!("{monday}T00:00:00"));
        let body = serde_json::json!({ "aulaToken": token, "childs": child_ids, "date": date });
        let resp = client
            .post(&cfg.api_url)
            .json(&body)
            .header("Accept", "application/json, text/plain, */*")
            .header("Origin", "https://www.aula.dk")
            .header("Referer", "https://www.aula.dk/")
            .send()
            .await
            .map_err(|e| e.to_string())?;
        if !resp.status().is_success() {
            return Err(format!("HTTP {} for uge {}", resp.status(), iso_week(*monday)));
        }
        let v: serde_json::Value = resp.json().await.map_err(|e| e.to_string())?;
        for (name, day_map) in parse_meals(&v) {
            if let Some(i) = child_index_by_name(children, &name) {
                reports[i].meals.extend(day_map);
            }
        }
    }
    Ok(())
}

/// Pay4it-svar: `{"Wallets":[{"Name":"..","Dates":{"YYYY-MM-DD..":["ret", ..]}}]}`.
pub fn parse_meals(v: &serde_json::Value) -> Vec<(String, BTreeMap<NaiveDate, Option<String>>)> {
    let mut out = Vec::new();
    for w in v.get("Wallets").and_then(|x| x.as_array()).into_iter().flatten() {
        let name = w.get("Name").and_then(|x| x.as_str()).unwrap_or("").to_string();
        let mut m = BTreeMap::new();
        if let Some(dates) = w.get("Dates").and_then(|x| x.as_object()) {
            for (k, dishes) in dates {
                let Some(d) = parse_date(k) else { continue };
                let list: Vec<&str> = dishes
                    .as_array()
                    .map(|a| a.iter().filter_map(|x| x.as_str()).collect())
                    .unwrap_or_default();
                m.insert(d, if list.is_empty() { None } else { Some(list.join("; ")) });
            }
        }
        out.push((name, m));
    }
    out
}

// ---------------------------------------------------------------------------
// HTML
// ---------------------------------------------------------------------------

const CSS: &str = r#"
:root{--bg:#f4f6f8;--card:#fff;--ink:#1d2b36;--mute:#6b7a86;--acc:#1f6f8b;--hit:#fff4d6;--line:#e3e8ec}
@media (prefers-color-scheme:dark){:root{--bg:#12181d;--card:#1b242b;--ink:#e6edf2;--mute:#93a4b1;--acc:#6cc0dd;--hit:#3a3220;--line:#2a353e}}
*{box-sizing:border-box}body{margin:0;font:16px/1.45 system-ui,-apple-system,Segoe UI,Roboto,sans-serif;background:var(--bg);color:var(--ink)}
header{padding:16px 16px 4px}h1{font-size:1.3rem;margin:0}header p{margin:4px 0 0;color:var(--mute);font-size:.9rem}
nav{display:flex;gap:8px;padding:8px 16px;position:sticky;top:0;background:var(--bg);z-index:1}
nav a{padding:6px 12px;border-radius:999px;background:var(--card);color:var(--acc);text-decoration:none;border:1px solid var(--line)}
section.child{padding:0 12px 12px}h2{font-size:1.15rem;margin:16px 4px 8px}
.card{background:var(--card);border:1px solid var(--line);border-radius:12px;padding:12px 14px;margin:0 0 10px}
.day h3{margin:0 0 6px;font-size:1rem}.muted{color:var(--mute)}.small{font-size:.85rem}
ul{margin:0;padding-left:18px}li{margin:2px 0}.tag{font-size:.75rem;color:var(--mute);margin-left:4px}
.meal{margin-top:6px}.hit{background:var(--hit)}details summary{cursor:pointer;font-weight:600}
.pre{white-space:pre-line;margin-top:6px}.warn{border-color:#d9822b}
"#;

fn render_html(
    children: &[Child],
    reports: &[ChildReport],
    shared: &ChildReport,
    days: &[NaiveDate],
    warnings: &[String],
    cfg: &OverviewConfig,
) -> String {
    let mut h = String::new();
    let now = Local::now().format("%d-%m-%Y %H:%M");
    let _ = write!(
        h,
        "<!DOCTYPE html><html lang=\"da\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width,initial-scale=1\"><title>Aula-overblik</title><style>{CSS}</style></head><body>"
    );
    let _ = write!(
        h,
        "<header><h1>Aula-overblik</h1><p>{} – {} · opdateret {now}</p></header><nav>",
        days[0].format("%d/%m"),
        days.last().unwrap().format("%d/%m")
    );
    for (i, c) in children.iter().enumerate() {
        let _ = write!(h, "<a href=\"#barn{i}\">{}</a>", esc(&c.display));
    }
    h.push_str("<a href=\"#faelles\">Fælles</a></nav>");

    if !warnings.is_empty() {
        h.push_str("<section class=\"child\"><div class=\"card warn\"><strong>Noget kunne ikke hentes</strong><ul>");
        for w in warnings {
            let _ = write!(h, "<li class=\"small\">{}</li>", esc(w));
        }
        h.push_str("</ul></div></section>");
    }

    for (i, (c, r)) in children.iter().zip(reports).enumerate() {
        let _ = write!(h, "<section class=\"child\" id=\"barn{i}\"><h2>{}</h2>", esc(&c.display));
        for d in days {
            let _ = write!(
                h,
                "<div class=\"card day\"><h3>{} {}</h3>",
                weekday_da(*d),
                d.format("%d/%m")
            );
            let evs: Vec<&EventItem> = r
                .events
                .get(d)
                .into_iter()
                .flatten()
                .chain(shared.events.get(d).into_iter().flatten())
                .collect();
            if evs.is_empty() {
                h.push_str("<div class=\"muted small\">Ingen begivenheder</div>");
            } else {
                h.push_str("<ul>");
                for e in evs {
                    let _ = write!(
                        h,
                        "<li><span class=\"muted\">{}</span> {}{}</li>",
                        esc(&e.time),
                        esc(&e.title),
                        if e.kind.is_empty() { String::new() } else { format!("<span class=\"tag\">{}</span>", esc(&e.kind)) }
                    );
                }
                h.push_str("</ul>");
            }
            if cfg.skolemad.is_some() {
                let meal = match r.meals.get(d) {
                    Some(Some(m)) => esc(m),
                    Some(None) => "<span class=\"muted\">Intet bestilt</span>".into(),
                    None => "<span class=\"muted\">Ingen data</span>".into(),
                };
                let _ = write!(h, "<div class=\"meal small\">🍽️ {meal}</div>");
            }
            h.push_str("</div>");
        }
        if cfg.ugeplan.is_some() {
            h.push_str("<div class=\"card\"><details open><summary>Ugeplan / lektier</summary>");
            if r.ugeplan.is_empty() {
                h.push_str("<div class=\"muted small\">Ingen ugeplan fundet</div>");
            }
            for (week, text) in &r.ugeplan {
                let _ = write!(h, "<div class=\"pre\"><strong>Uge {}</strong>\n{}</div>", esc(week), esc(text));
            }
            h.push_str("</details></div>");
        }
        render_items(&mut h, "Beskeder", &r.messages);
        h.push_str("</section>");
    }

    h.push_str("<section class=\"child\" id=\"faelles\"><h2>Fælles</h2>");
    render_items(&mut h, "Beskeder", &shared.messages);
    render_items(&mut h, "Opslag (Overblik)", &shared.posts);
    h.push_str("</section></body></html>");
    h
}

fn render_items(h: &mut String, heading: &str, items: &[Item]) {
    let _ = write!(h, "<div class=\"card\"><details open><summary>{heading} ({})</summary>", items.len());
    if items.is_empty() {
        h.push_str("<div class=\"muted small\">Intet nyt</div>");
    }
    for it in items {
        let cls = if it.hit { "card hit" } else { "card" };
        let _ = write!(
            h,
            "<div class=\"{cls}\" style=\"margin-top:8px\"><div class=\"small muted\">{}</div><strong>{}</strong><details><summary class=\"small\">Vis tekst</summary><div class=\"pre small\">{}</div></details></div>",
            esc(&it.date),
            esc(&it.title),
            esc(&it.text)
        );
    }
    h.push_str("</details></div>");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn school_days_skip_weekend() {
        // 2026-12-10 er en torsdag
        let d = NaiveDate::from_ymd_opt(2026, 12, 10).unwrap();
        let v = school_days(d, 5);
        let s: Vec<String> = v.iter().map(|d| d.to_string()).collect();
        assert_eq!(s, ["2026-12-10", "2026-12-11", "2026-12-14", "2026-12-15", "2026-12-16"]);
    }

    #[test]
    fn iso_week_format() {
        assert_eq!(iso_week(NaiveDate::from_ymd_opt(2027, 1, 1).unwrap()), "2026-W53");
    }

    #[test]
    fn meals_parse() {
        let v = serde_json::json!({"Wallets":[{"Name":"Anna Test","Dates":{"2026-12-14T00:00:00":["Lasagne"],"2026-12-15T00:00:00":[]}}]});
        let p = parse_meals(&v);
        assert_eq!(p[0].0, "Anna Test");
        let d = NaiveDate::from_ymd_opt(2026, 12, 14).unwrap();
        assert_eq!(p[0].1[&d].as_deref(), Some("Lasagne"));
        assert_eq!(p[0].1[&(d + Duration::days(1))], None);
    }

    #[test]
    fn meebook_parse() {
        let v = serde_json::json!([{"id":1,"name":"Anna Test Testesen","unilogin":"x","weekPlan":[
            {"date":"mandag 14. dec.","tasks":[{"id":1,"type":"comment","group":"3A","pill":"Dansk","content":"<p>Læs s. 4</p>"}]},
            {"date":"tirsdag 15. dec.","tasks":[]}
        ]}]);
        let p = parse_meebook(&v);
        assert_eq!(p.len(), 1);
        assert_eq!(p[0].0, "Anna Test Testesen");
        assert_eq!(p[0].1, "mandag 14. dec.\n• Dansk: Læs s. 4");
    }

    #[test]
    fn child_match_uses_first_word_on_both_sides() {
        let kids = vec![Child { first_name: "Anna Marie".into(), display: "Anna".into(), inst_profile_id: None, user_id: None }];
        assert_eq!(child_index_by_name(&kids, "Anna Marie Testesen"), Some(0));
        assert_eq!(child_index_by_name(&kids, "Bo Test"), None);
    }

    #[test]
    fn html_text_and_escape() {
        assert_eq!(html_to_text("<p>Læs s. 4</p><ul><li>Matematik</li></ul>"), "Læs s. 4\n• Matematik");
        assert_eq!(esc("<b>&"), "&lt;b&gt;&amp;");
    }

    #[test]
    fn render_smoke() {
        let kids = vec![Child { first_name: "Anna".into(), display: "Anna".into(), inst_profile_id: Some(1), user_id: Some("u1".into()) }];
        let mut r = ChildReport::default();
        let d = NaiveDate::from_ymd_opt(2026, 12, 14).unwrap();
        r.events.entry(d).or_default().push(EventItem { time: "08:00–12:00".into(), title: "Tur <til> skoven".into(), kind: "Tur".into() });
        r.meals.insert(d, Some("Lasagne".into()));
        let cfg = OverviewConfig { skolemad: Some(SkolemadConfig { widget_id: "x".into(), api_url: "x".into() }), ..Default::default() };
        let html = render_html(&kids, &[r], &ChildReport::default(), &[d], &[], &cfg);
        assert!(html.contains("Tur &lt;til&gt; skoven"));
        assert!(html.contains("Lasagne"));
        assert!(html.contains("Mandag 14/12"));
    }

    #[test]
    fn keywords_case_insensitive() {
        assert!(matches_keywords("Vi skal på TUR i morgen", &["tur".into()]));
        assert!(!matches_keywords("Ingenting", &["tur".into()]));
    }
}
