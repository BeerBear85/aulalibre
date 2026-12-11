package dk.aulaoverblik.app

import android.app.Activity
import android.content.Intent
import android.os.Bundle
import android.view.Menu
import android.view.MenuItem
import android.webkit.WebView
import android.widget.Toast
import androidx.swiperefreshlayout.widget.SwipeRefreshLayout
import org.json.JSONObject
import java.io.File
import java.text.SimpleDateFormat
import java.util.Date
import java.util.Locale
import java.util.concurrent.Executors

class MainActivity : Activity() {
    private lateinit var store: SecureStore
    private lateinit var web: WebView
    private lateinit var swipe: SwipeRefreshLayout
    private val worker = Executors.newSingleThreadExecutor()
    private var busy = false
    /** Brugeren afbrød login: åbn ikke login igen automatisk før de beder om det. */
    private var loginDeclined = false

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        store = SecureStore(this)
        web = WebView(this).apply {
            settings.javaScriptEnabled = true // overblikkets dag-navigation
            settings.allowFileAccess = false
            settings.allowContentAccess = false
        }
        swipe = SwipeRefreshLayout(this).apply {
            addView(web)
            setOnRefreshListener { loginDeclined = false; refresh() }
        }
        setContentView(swipe)

        val cached = store.get(SecureStore.HTML)
        if (cached != null) show(cached) else showMessage("Henter overblik …")
    }

    override fun onResume() {
        super.onResume()
        // Opdater ved hver åbning (som aftalt: ingen baggrundskørsel).
        refresh()
    }

    private fun refresh() {
        if (busy) return
        val tokens = store.get(SecureStore.TOKENS)
        if (tokens == null) {
            swipe.isRefreshing = false
            if (loginDeclined) return
            startActivityForResult(Intent(this, LoginActivity::class.java), REQ_LOGIN)
            return
        }
        busy = true
        swipe.isRefreshing = true
        val config = store.get(SecureStore.CONFIG) ?: SecureStore.DEFAULT_CONFIG
        val workDir = File(noBackupFilesDir, "work").absolutePath
        worker.execute {
            val res = runCatching { JSONObject(Native.buildOverview(workDir, tokens, config)) }
                .getOrElse { JSONObject().put("ok", false).put("error", it.toString()) }
            runOnUiThread { onResult(res) }
        }
    }

    private fun onResult(res: JSONObject) {
        busy = false
        swipe.isRefreshing = false
        res.optString("tokens").takeIf { it.isNotEmpty() }?.let { store.put(SecureStore.TOKENS, it) }
        when {
            res.optBoolean("ok") -> {
                val html = res.getString("html")
                store.put(SecureStore.HTML, html)
                store.put(SecureStore.UPDATED, now())
                show(html)
            }
            res.optBoolean("needLogin") -> {
                store.put(SecureStore.TOKENS, null)
                Toast.makeText(this, "Login udløbet – log ind med MitID", Toast.LENGTH_LONG).show()
                startActivityForResult(Intent(this, LoginActivity::class.java), REQ_LOGIN)
            }
            else -> {
                val err = res.optString("error", "ukendt fejl")
                if (store.get(SecureStore.HTML) == null) showMessage("Fejl: $err")
                Toast.makeText(this, "Kunne ikke opdatere: $err", Toast.LENGTH_LONG).show()
            }
        }
    }

    @Deprecated("Activity-API'et er tilstrækkeligt her")
    override fun onActivityResult(requestCode: Int, resultCode: Int, data: Intent?) {
        super.onActivityResult(requestCode, resultCode, data)
        if (requestCode == REQ_LOGIN && resultCode != RESULT_OK) {
            loginDeclined = true
            if (store.get(SecureStore.HTML) == null) showMessage("Ikke logget ind. Træk ned for at prøve igen.")
        }
        // onResume kører bagefter og opdaterer.
    }

    private fun show(html: String) =
        web.loadDataWithBaseURL("https://aula.invalid/", html, "text/html", "utf-8", null)

    private fun showMessage(msg: String) = show(
        "<html><head><meta name='viewport' content='width=device-width'></head>" +
            "<body style='font-family:sans-serif;padding:24px;color:#567'>" +
            android.text.Html.escapeHtml(msg) + "</body></html>"
    )

    private fun now() = SimpleDateFormat("dd/MM HH:mm", Locale("da")).format(Date())

    override fun onCreateOptionsMenu(menu: Menu): Boolean {
        menu.add(0, 1, 0, R.string.menu_refresh)
        menu.add(0, 2, 1, R.string.menu_settings)
        menu.add(0, 3, 2, R.string.menu_login)
        menu.add(0, 4, 3, R.string.menu_logout)
        menu.add(0, 5, 4, R.string.menu_demo)
        menu.add(0, 6, 5, "Login-log")
        return true
    }

    override fun onOptionsItemSelected(item: MenuItem): Boolean {
        when (item.itemId) {
            1 -> { loginDeclined = false; refresh() }
            2 -> startActivity(Intent(this, SettingsActivity::class.java))
            3 -> startActivityForResult(Intent(this, LoginActivity::class.java), REQ_LOGIN)
            4 -> {
                store.put(SecureStore.TOKENS, null)
                store.put(SecureStore.HTML, null)
                android.webkit.CookieManager.getInstance().removeAllCookies(null)
                showMessage("Logget ud.")
            }
            5 -> show(JSONObject(Native.demo()).getString("html"))
            6 -> android.app.AlertDialog.Builder(this)
                .setTitle("Login-log")
                .setMessage(LoginLog.text())
                .setPositiveButton("Kopiér") { _, _ ->
                    val cm = getSystemService(CLIPBOARD_SERVICE) as android.content.ClipboardManager
                    cm.setPrimaryClip(android.content.ClipData.newPlainText("login-log", LoginLog.text()))
                }
                .setNegativeButton("Luk", null)
                .show()
            else -> return super.onOptionsItemSelected(item)
        }
        return true
    }

    companion object { const val REQ_LOGIN = 1 }
}
