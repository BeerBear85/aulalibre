package dk.aulaoverblik.app

import android.content.Context
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import android.util.Base64
import java.security.KeyStore
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec

/**
 * Krypteret lager (AES-GCM med nøgle i Android Keystore).
 * Bruges til tokens, seneste overblik og konfiguration (indeholder børnenes navne).
 */
class SecureStore(context: Context) {
    private val prefs = context.getSharedPreferences("secure", Context.MODE_PRIVATE)

    private fun key(): SecretKey {
        val ks = KeyStore.getInstance("AndroidKeyStore").apply { load(null) }
        (ks.getEntry(ALIAS, null) as? KeyStore.SecretKeyEntry)?.let { return it.secretKey }
        val gen = KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, "AndroidKeyStore")
        gen.init(
            KeyGenParameterSpec.Builder(ALIAS, KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT)
                .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
                .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
                .setKeySize(256)
                .build()
        )
        return gen.generateKey()
    }

    fun put(name: String, value: String?) {
        if (value == null) { prefs.edit().remove(name).apply(); return }
        val c = Cipher.getInstance(TRANSFORM)
        c.init(Cipher.ENCRYPT_MODE, key())
        val ct = c.doFinal(value.toByteArray(Charsets.UTF_8))
        val blob = c.iv + ct
        prefs.edit().putString(name, Base64.encodeToString(blob, Base64.NO_WRAP)).apply()
    }

    fun get(name: String): String? {
        val b64 = prefs.getString(name, null) ?: return null
        return try {
            val blob = Base64.decode(b64, Base64.NO_WRAP)
            val c = Cipher.getInstance(TRANSFORM)
            c.init(Cipher.DECRYPT_MODE, key(), GCMParameterSpec(128, blob, 0, IV_LEN))
            String(c.doFinal(blob, IV_LEN, blob.size - IV_LEN), Charsets.UTF_8)
        } catch (e: Exception) {
            // Nøglen er væk (fx efter gendannelse): glem værdien.
            prefs.edit().remove(name).apply()
            null
        }
    }

    companion object {
        private const val ALIAS = "aula_overblik"
        private const val TRANSFORM = "AES/GCM/NoPadding"
        private const val IV_LEN = 12

        const val TOKENS = "tokens"
        const val HTML = "html"
        const val CONFIG = "config"
        const val UPDATED = "updated"

        val DEFAULT_CONFIG = """
            # Samme format som overview.yaml på PC'en.
            # Udelad 'children' for at tage alle børn med.
            # children:
            #   - name: Fornavn1
            #   - name: Fornavn2

            days: 5
            lookback_days: 7
            keywords: [tur, udflugt, ekskursion, husk, idrætsdag, skovdag, forældremøde]
            only_keyword_matches: false

            ugeplan:
              widget_id: "0004"
              api_url: https://app.meebook.com/aulaapi

            skolemad:
              widget_id: "0118"
              api_url: https://kkapi.pay4it.dk/V2/Wallet/AulaSchoolInfoV2
        """.trimIndent() + "\n"
    }
}
