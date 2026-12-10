package dk.aulaoverblik.app

/** Rust-koden (aula/aula-api + overblikket fra aula-cli). Alle svar er JSON. */
object Native {
    init { System.loadLibrary("aula_android") }

    /** {"url","redirect","state","verifier"} */
    external fun startLogin(): String

    /** {"ok", "tokens" | "error"} */
    external fun finishLogin(redirectUrl: String, state: String, verifier: String): String

    /** {"ok", "html", "warnings", "tokens"?, "needLogin"?, "error"?} */
    external fun buildOverview(workDir: String, tokensJson: String, configYaml: String): String

    /** {"ok", "html"} med opdigtede data. */
    external fun demo(): String
}
