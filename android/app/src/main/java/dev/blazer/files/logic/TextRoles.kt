package dev.blazer.files.logic

import dev.blazer.files.logic.LawnchairFonts.Role

/**
 * Which of Lawnchair's font roles each of Blazer's text elements is drawn in
 * (owner 2026-12-24: Lawnchair chooses the fonts, Blazer follows).  THE one
 * table: change a line here to move an element to another role.  Text sizes
 * stay Blazer's own settings; only the typeface follows the role.
 *
 * Tree depth is the one [TreeRowTint] / `GlassPalette.layerColor` use:
 * places, the Favourites and Search headers = 0, their children 1, …
 */
object TextRoles {

    enum class Element {
        TOOLBAR_TITLE,
        DIALOG_TITLE,
        /** Tree layer 0: places, Favourites / Search headers. */
        TREE_LAYER_0,
        TREE_LAYER_1,
        /** Names in tree layer 2 and deeper. */
        TREE_DEEP,
        GRID_NAME,
        /** A row's second / third line: link target, size, date, item count, status. */
        ROW_SECOND_LINE,
        PATH_LINE,
        STRIP_LABEL,
        /** Dialog messages, buttons, list items, menus, text fields. */
        DIALOG_TEXT,
        SETTINGS_TEXT,
        VIEWER_CHROME,
    }

    /**
     * Owner 2026-12-24: only the places (root rows) get a heading font, the
     * heading-MEDIUM role; everything else is the body role, so the file
     * manager does not get too busy.  Heading, body medium and the home
     * screen's workspace role are not used.
     */
    val TABLE: Map<Element, Role> = mapOf(
        Element.TREE_LAYER_0 to Role.HEADING_MEDIUM,
        Element.TREE_LAYER_1 to Role.BODY,
        Element.TREE_DEEP to Role.BODY,
        Element.GRID_NAME to Role.BODY,
        Element.ROW_SECOND_LINE to Role.BODY,
        Element.PATH_LINE to Role.BODY,
        Element.STRIP_LABEL to Role.BODY,
        Element.TOOLBAR_TITLE to Role.BODY,
        Element.DIALOG_TITLE to Role.BODY,
        Element.DIALOG_TEXT to Role.BODY,
        Element.SETTINGS_TEXT to Role.BODY,
        Element.VIEWER_CHROME to Role.BODY,
    )

    /** The roles the table uses: only these are read and loaded. */
    val USED: Set<Role> get() = TABLE.values.toSet()

    fun roleOf(element: Element): Role = TABLE.getValue(element)

    /** The name of a tree row at [depth]. */
    fun treeName(depth: Int): Element = when {
        depth <= 0 -> Element.TREE_LAYER_0
        depth == 1 -> Element.TREE_LAYER_1
        else -> Element.TREE_DEEP
    }
}
