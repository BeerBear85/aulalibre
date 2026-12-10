package dk.aulaoverblik.app

import android.app.Activity
import android.graphics.Typeface
import android.os.Bundle
import android.text.InputType
import android.view.Gravity
import android.widget.Button
import android.widget.EditText
import android.widget.LinearLayout
import android.widget.TextView
import android.widget.Toast

/** Rediger konfigurationen (samme YAML som overview.yaml på PC'en). */
class SettingsActivity : Activity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        val store = SecureStore(this)
        val pad = (16 * resources.displayMetrics.density).toInt()

        val info = TextView(this).apply {
            text = "Kopiér gerne indholdet af din overview.yaml hertil. Gemmes krypteret på telefonen."
            setPadding(0, 0, 0, pad / 2)
        }
        val edit = EditText(this).apply {
            setText(store.get(SecureStore.CONFIG) ?: SecureStore.DEFAULT_CONFIG)
            typeface = Typeface.MONOSPACE
            textSize = 13f
            gravity = Gravity.TOP
            inputType = InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_FLAG_MULTI_LINE or
                InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS
            setHorizontallyScrolling(true)
        }
        val save = Button(this).apply {
            setText(R.string.save)
            setOnClickListener {
                store.put(SecureStore.CONFIG, edit.text.toString())
                Toast.makeText(this@SettingsActivity, "Gemt", Toast.LENGTH_SHORT).show()
                finish()
            }
        }
        val reset = Button(this).apply {
            setText(R.string.reset)
            setOnClickListener { edit.setText(SecureStore.DEFAULT_CONFIG) }
        }
        val buttons = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            addView(reset); addView(save)
        }
        setContentView(LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(pad, pad, pad, pad)
            addView(info)
            addView(edit, LinearLayout.LayoutParams(LinearLayout.LayoutParams.MATCH_PARENT, 0, 1f))
            addView(buttons)
        })
    }
}
