package dk.aulaoverblik.app

import android.app.Activity
import android.graphics.Bitmap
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

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        val start = JSONObject(Native.startLogin())
        val redirect = start.getString("redirect").trimEnd('/')
        val state = start.getString("state")
        val verifier = start.getString("verifier")

        val web = WebView(this)
        CookieManager.getInstance().setAcceptThirdPartyCookies(web, true)
        web.settings.apply {
            javaScriptEnabled = true
            domStorageEnabled = true
            // Nogle login-sider afviser WebView-markøren "; wv".
            userAgentString = userAgentString.replace("; wv", "")
        }
        web.webViewClient = object : WebViewClient() {
            override fun shouldOverrideUrlLoading(view: WebView, req: WebResourceRequest): Boolean =
                intercept(req.url.toString())

            override fun onPageStarted(view: WebView, url: String, favicon: Bitmap?) {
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
