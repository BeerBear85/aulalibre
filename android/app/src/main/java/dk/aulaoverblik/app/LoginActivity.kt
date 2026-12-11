package dk.aulaoverblik.app

import android.app.Activity
import android.content.ActivityNotFoundException
import android.content.Intent
import android.graphics.Bitmap
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.webkit.CookieManager
import android.webkit.WebResourceRequest
import android.webkit.WebView
import android.webkit.WebViewClient
import android.widget.Toast
import org.json.JSONObject
import java.util.concurrent.Executors

/**
 * MitID-login i en indbygget WebView. Når Aula sender os videre til
 * redirect-URL'en (https://app-private.aula.dk?code=...), fanges den her
 * og byttes til tokens – ingen manuel kopiering.
 */
class LoginActivity : Activity() {
    private val worker = Executors.newSingleThreadExecutor()
    private var handled = false
    private lateinit var web: WebView

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        val start = JSONObject(Native.startLogin())
        val redirect = start.getString("redirect").trimEnd('/')
        val state = start.getString("state")
        val verifier = start.getString("verifier")

        LoginLog.clear()
        web = WebView(this)
        CookieManager.getInstance().setAcceptThirdPartyCookies(web, true)
        web.settings.apply {
            javaScriptEnabled = true
            domStorageEnabled = true
            setSupportMultipleWindows(false) // window.open → samme WebView
            // Nogle login-sider afviser WebView-markøren "; wv".
            userAgentString = userAgentString.replace("; wv", "")
        }
        web.webViewClient = object : WebViewClient() {
            override fun shouldOverrideUrlLoading(view: WebView, req: WebResourceRequest): Boolean {
                val url = req.url.toString()
                LoginLog.add(url)
                return intercept(url) || openExternalApp(req.url)
            }

            override fun onPageStarted(view: WebView, url: String, favicon: Bitmap?) {
                LoginLog.add(url)
                if (intercept(url)) view.stopLoading()
            }

            private fun intercept(url: String): Boolean {
                if (!url.startsWith(redirect) || !url.contains("code=") && !url.contains("error=")) return false
                if (handled) return true
                handled = true
                worker.execute {
                    val res = runCatching { JSONObject(Native.finishLogin(url, state, verifier)) }
                        .getOrElse { JSONObject().put("ok", false).put("error", it.toString()) }
                    runOnUiThread { done(res) }
                }
                return true
            }
        }
        setContentView(web)
        web.loadUrl(start.getString("url"))
    }

    /**
     * MitID "app-switch": siden prøver at åbne MitID-appen. I en WebView sker
     * det ikke af sig selv, så vi sender linket videre til Android.
     * - intent:// og andre ikke-web-skemaer åbnes altid eksternt.
     * - https-links på *.mitid.dk åbnes eksternt, KUN hvis en app (ikke en
     *   browser) kan håndtere dem; ellers fortsætter WebView'en normalt.
     * Når du har godkendt i MitID-appen, skifter du tilbage hertil, og
     * login-siden fortsætter selv.
     */
    private fun openExternalApp(uri: Uri): Boolean {
        val scheme = uri.scheme?.lowercase() ?: return false
        if (scheme == "intent") {
            return try {
                val intent = Intent.parseUri(uri.toString(), Intent.URI_INTENT_SCHEME)
                intent.addCategory(Intent.CATEGORY_BROWSABLE)
                intent.component = null
                intent.selector = null
                startActivity(intent)
                LoginLog.add("→ åbnet eksternt (intent)")
                true
            } catch (e: Exception) {
                val fallback = runCatching {
                    Intent.parseUri(uri.toString(), Intent.URI_INTENT_SCHEME).getStringExtra("browser_fallback_url")
                }.getOrNull()
                LoginLog.add("→ intent fejlede: ${e.javaClass.simpleName}")
                if (fallback != null) { web.loadUrl(fallback); true } else true
            }
        }
        if (scheme != "http" && scheme != "https") {
            return try {
                startActivity(Intent(Intent.ACTION_VIEW, uri).addCategory(Intent.CATEGORY_BROWSABLE))
                LoginLog.add("→ åbnet eksternt ($scheme)")
                true
            } catch (e: ActivityNotFoundException) {
                LoginLog.add("→ ingen app til $scheme")
                true
            }
        }
        val host = uri.host?.lowercase() ?: return false
        if (host == "mitid.dk" || host.endsWith(".mitid.dk")) {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                return try {
                    startActivity(
                        Intent(Intent.ACTION_VIEW, uri)
                            .addCategory(Intent.CATEGORY_BROWSABLE)
                            .addFlags(Intent.FLAG_ACTIVITY_REQUIRE_NON_BROWSER)
                    )
                    LoginLog.add("→ åbnet i MitID-app")
                    true
                } catch (e: ActivityNotFoundException) {
                    false
                }
            }
        }
        return false
    }

    private fun done(res: JSONObject) {
        if (res.optBoolean("ok")) {
            SecureStore(this).put(SecureStore.TOKENS, res.getString("tokens"))
            setResult(RESULT_OK)
        } else {
            Toast.makeText(this, "Login fejlede: " + res.optString("error"), Toast.LENGTH_LONG).show()
            setResult(RESULT_CANCELED)
        }
        finish()
    }
}
