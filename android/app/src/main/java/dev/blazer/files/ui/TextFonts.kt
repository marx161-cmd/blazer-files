package dev.blazer.files.ui

import android.graphics.Typeface
import android.view.View
import android.view.ViewGroup
import android.widget.TextView
import androidx.appcompat.widget.Toolbar
import dev.blazer.files.R
import dev.blazer.files.logic.TextRoles

/**
 * Draws a TextView in the Lawnchair font of its text element
 * ([TextRoles] table, typefaces from [LawnchairTypefaces]).
 *
 * The view's own typeface is remembered the first time it is touched; when its
 * role has no Lawnchair font it gets exactly that one back, so without
 * Lawnchair every view keeps the look it had before this existed.  A bold /
 * italic view keeps its style on top of the new face.  Only a tag lookup and
 * an array read per call: rows may call it on every bind.
 */
object TextFonts {

    private object NoTypeface

    fun apply(tv: TextView, element: TextRoles.Element) {
        if (tv.getTag(R.id.blazer_text_element) !== element) tv.setTag(R.id.blazer_text_element, element)
        val saved = tv.getTag(R.id.blazer_typeface_original)
        val original: Typeface? = when (saved) {
            null -> tv.typeface.also { tv.setTag(R.id.blazer_typeface_original, it ?: NoTypeface) }
            is Typeface -> saved
            else -> null
        }
        val face = LawnchairTypefaces.typeface(TextRoles.roleOf(element))
        val want = if (face == null) {
            original
        } else {
            val style = original?.style ?: Typeface.NORMAL
            if (style == Typeface.NORMAL) face else Typeface.create(face, style)
        }
        if (tv.typeface !== want) tv.typeface = want
    }

    /** A TextView made in code, drawn as [element]; returns it for chaining. */
    fun <T : TextView> body(tv: T, element: TextRoles.Element): T {
        runCatching { apply(tv, element) }
        return tv
    }

    /** Every TextView under [root] that was given an element: drawn in its role's current font. */
    fun refreshTree(root: View) {
        if (root is TextView) {
            (root.getTag(R.id.blazer_text_element) as? TextRoles.Element)?.let { apply(root, it) }
        }
        if (root is ViewGroup) for (i in 0 until root.childCount) refreshTree(root.getChildAt(i))
    }

    /** Toolbars make their title view in code (no inflater): give them theirs. */
    fun applyToolbars(root: View) {
        if (root is Toolbar) {
            for (i in 0 until root.childCount) {
                (root.getChildAt(i) as? TextView)?.let { apply(it, TextRoles.Element.TOOLBAR_TITLE) }
            }
            return
        }
        if (root is ViewGroup) for (i in 0 until root.childCount) applyToolbars(root.getChildAt(i))
    }

    /** Every TextView under [root] as [element] (pages built in code: Settings). */
    fun applyAll(root: View, element: TextRoles.Element) {
        if (root is TextView) apply(root, element)
        if (root is ViewGroup) for (i in 0 until root.childCount) applyAll(root.getChildAt(i), element)
    }
}
