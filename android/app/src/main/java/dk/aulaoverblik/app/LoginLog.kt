package dk.aulaoverblik.app

import android.net.Uri

/**
 * Hvilke sider login-forløbet besøgte (kun skema+vært+sti, aldrig
 * query-parametre, så koder/tokens ikke gemmes). Vises under menuen
 * "Login-log" og bruges til fejlsøgning af MitID.
 */
object LoginLog {
    private val lines = ArrayList<String>()

    @Synchronized fun clear() = lines.clear()

    @Synchronized fun add(entry: String) {
        val text = if (entry.contains("://")) {
            runCatching { Uri.parse(entry).let { "${it.scheme}://${it.host ?: ""}${it.path ?: ""}" } }
                .getOrDefault(entry.substringBefore('?'))
        } else entry
        if (lines.lastOrNull() != text) lines.add(text)
        while (lines.size > 60) lines.removeAt(0)
    }

    @Synchronized fun text(): String = if (lines.isEmpty()) "(tom)" else lines.joinToString("\n")
}
