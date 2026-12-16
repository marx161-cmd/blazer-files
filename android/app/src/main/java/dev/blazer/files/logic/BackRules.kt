package dev.blazer.files.logic

/**
 * What the system Back does in the browser (round 1, 2026-12-16).
 *
 * After twig: Back is pane-local first, then twig's "Up until the top, then
 * close" back action (`Prefs.BackAction.UP`; twig's `PaneViewModel.up()`
 * collapses the current folder and makes its parent current, and at a root
 * there is no current folder left, so Back closes).  Before that, as the
 * owner asked: an open search closes first, then a selection is cleared.
 *
 * The picker keeps the framework's Back (cancel the pick).
 */
object BackRules {

    enum class Step {
        /** The copy/move destination bar is open: cancel it. */
        CANCEL_DESTINATION,

        /** Close the search results, back to the tree. */
        CLOSE_SEARCH,

        /** Untick everything. */
        CLEAR_SELECTION,

        /** Collapse the current folder and make its parent current. */
        UP,

        /** The current folder is a root row that is open: collapse it. */
        COLLAPSE_ROOT,

        /** Nothing left to undo: leave the app (the framework's Back). */
        LEAVE,
    }

    /**
     * @param atRootRow the current folder is one of the pane's root rows
     *   (Internal storage, a place's start folder, …)
     * @param rootExpanded that root row is open
     * @param hasParent the current folder has a parent to go to
     */
    fun next(
        destinationOpen: Boolean,
        searchOpen: Boolean,
        hasSelection: Boolean,
        atRootRow: Boolean,
        rootExpanded: Boolean,
        hasParent: Boolean,
    ): Step = when {
        destinationOpen -> Step.CANCEL_DESTINATION
        searchOpen -> Step.CLOSE_SEARCH
        hasSelection -> Step.CLEAR_SELECTION
        atRootRow -> if (rootExpanded) Step.COLLAPSE_ROOT else Step.LEAVE
        hasParent -> Step.UP
        else -> Step.LEAVE
    }
}
