package dev.blazer.files.ui

import android.content.Context
import android.util.AttributeSet
import android.view.View
import android.widget.TextView
import androidx.appcompat.app.AppCompatViewInflater
import androidx.appcompat.widget.AppCompatButton
import androidx.appcompat.widget.AppCompatCheckBox
import androidx.appcompat.widget.AppCompatCheckedTextView
import androidx.appcompat.widget.AppCompatEditText
import androidx.appcompat.widget.AppCompatRadioButton
import androidx.appcompat.widget.AppCompatTextView
import dev.blazer.files.logic.TextRoles

/**
 * AppCompat's view inflater (theme attribute `viewInflaterClass`) with one
 * addition: every text view inflated from XML — layouts, the strip, dialog
 * titles / messages / buttons / list items, menus — is drawn in its Lawnchair
 * role's font ([TextFonts]).  Rows re-apply their own element on bind; a
 * change of font reaches views already on screen through
 * [TextFonts.refreshTree].
 */
class FontViewInflater : AppCompatViewInflater() {

    override fun createTextView(context: Context, attrs: AttributeSet?): AppCompatTextView =
        super.createTextView(context, attrs).also { tag(it, attrs) }

    override fun createButton(context: Context, attrs: AttributeSet?): AppCompatButton =
        super.createButton(context, attrs).also { tag(it, attrs) }

    override fun createCheckedTextView(context: Context, attrs: AttributeSet?): AppCompatCheckedTextView =
        super.createCheckedTextView(context, attrs).also { tag(it, attrs) }

    override fun createEditText(context: Context, attrs: AttributeSet?): AppCompatEditText =
        super.createEditText(context, attrs).also { tag(it, attrs) }

    override fun createRadioButton(context: Context, attrs: AttributeSet?): AppCompatRadioButton =
        super.createRadioButton(context, attrs).also { tag(it, attrs) }

    override fun createCheckBox(context: Context, attrs: AttributeSet?): AppCompatCheckBox =
        super.createCheckBox(context, attrs).also { tag(it, attrs) }

    /**
     * The alert dialog's title is AppCompat's own `DialogTitle` class, which
     * the base inflater leaves to reflection; made here so it gets its font.
     */
    override fun createView(context: Context, name: String, attrs: AttributeSet): View? {
        if (!name.endsWith(".DialogTitle")) return null
        return runCatching {
            Class.forName(name).getConstructor(Context::class.java, AttributeSet::class.java)
                .newInstance(context, attrs) as View
        }.getOrNull()?.also { (it as? TextView)?.let { tv -> tag(tv, attrs) } }
    }

    private fun tag(tv: TextView, attrs: AttributeSet?) {
        val id = attrs?.getAttributeResourceValue(ANDROID_NS, "id", 0) ?: 0
        val element = when {
            id == androidx.appcompat.R.id.alertTitle -> TextRoles.Element.DIALOG_TITLE
            STRIP_STYLE != 0 && attrs?.styleAttribute == STRIP_STYLE -> TextRoles.Element.STRIP_LABEL
            else -> TextRoles.Element.DIALOG_TEXT
        }
        try {
            TextFonts.apply(tv, element)
        } catch (t: Throwable) {
            android.util.Log.w("blazer-fonts", "font not applied: $t")
        }
    }

    companion object {
        private const val ANDROID_NS = "http://schemas.android.com/apk/res/android"
        private val STRIP_STYLE = dev.blazer.files.R.style.StripLabel
    }
}
