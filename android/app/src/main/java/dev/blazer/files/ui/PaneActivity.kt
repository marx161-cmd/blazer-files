package dev.blazer.files.ui

import android.Manifest
import android.content.ClipData
import android.content.ClipDescription
import android.content.Intent
import android.content.pm.PackageManager
import android.content.res.Configuration
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.os.Environment
import android.os.Handler
import android.os.Looper
import android.provider.Settings
import android.text.InputType
import android.view.LayoutInflater
import android.view.Menu
import android.view.MenuItem
import android.view.View
import android.view.ViewGroup
import android.widget.AdapterView
import android.widget.ArrayAdapter
import android.widget.Button
import android.widget.CheckBox
import android.widget.EditText
import android.widget.LinearLayout
import android.widget.ProgressBar
import android.widget.Spinner
import android.widget.TextView
import android.widget.Toast
import androidx.activity.OnBackPressedCallback
import androidx.appcompat.app.AlertDialog
import androidx.appcompat.widget.Toolbar
import dev.blazer.files.Core
import dev.blazer.files.NativeBridge
import dev.blazer.files.Format
import dev.blazer.files.R
import dev.blazer.files.logic.Answers
import dev.blazer.files.logic.ArchiveFormats
import dev.blazer.files.logic.BatchRename
import dev.blazer.files.logic.RegexRename
import dev.blazer.files.logic.EntryNames
import dev.blazer.files.logic.FileClipboard
import dev.blazer.files.logic.FolderSorts
import dev.blazer.files.logic.GlassPalette
import dev.blazer.files.logic.IconTable
import dev.blazer.files.logic.ImmichRules
import dev.blazer.files.logic.PaneLocation
import dev.blazer.files.logic.NetStates
import dev.blazer.files.logic.NameDialogRules
import dev.blazer.files.logic.NetPlaces
import dev.blazer.files.logic.OpenRules
import dev.blazer.files.logic.PathBytes
import dev.blazer.files.logic.PlannedSize
import dev.blazer.files.logic.Place
import dev.blazer.files.logic.PlaceError
import dev.blazer.files.logic.PlaceField
import dev.blazer.files.logic.PlaceStore
import dev.blazer.files.logic.PropertyFacts
import dev.blazer.files.logic.Proto
import dev.blazer.files.logic.RetryRules
import dev.blazer.files.logic.SavedLocation
import dev.blazer.files.logic.SavedLocations
import dev.blazer.files.logic.SelectionEntry
import dev.blazer.files.provider.DocUri
import dev.blazer.files.ui.holo.HoloMode
import dev.blazer.files.wire.JobSnapshot
import dev.blazer.files.wire.PropertiesRecord
import dev.blazer.files.wire.QuestionRecord

/**
 * The browser: two resident panes, the vertical action column between them,
 * and the dialogs (sort, new folder, rename, delete, properties, search,
 * transfer progress, conflict questions).
 */
open class PaneActivity : BlazerActivity(), PaneFragment.Host, Transfers.Listener, NetSession.Listener {

    private lateinit var panes: PaneLayout
    private lateinit var toolbar: Toolbar
    private lateinit var destinationBar: View
    private lateinit var destinationText: TextView
    private lateinit var pickerBar: View
    private lateinit var pickerSummary: TextView
    private lateinit var pickerConfirm: Button

    private lateinit var paneA: PaneFragment
    private lateinit var paneB: PaneFragment
    private var activePane = 0

    private var progressDialog: AlertDialog? = null
    private var progressViews: View? = null
    private var progressJob: Long = 0

    private var questionDialog: AlertDialog? = null
    private var resumed = false
    private val main = Handler(Looper.getMainLooper())

    /** Open Properties cards' checksum runs: stopped on dismiss and in [onDestroy]. */
    private val checksumRuns = HashSet<ChecksumRun>()

    private var destinationMode = false
    private var destinationMove = false
    private var destinationSource: PaneFragment? = null

    /** The host key dialog is state, like a job question: one at a time. */
    private var hostKeyDialog: AlertDialog? = null
    private var hostKeyShownFor: String? = null

    // ------------------------------------------------------------------

    /**
     * A picker that hands its request to another screen (the photo grid)
     * returns true: nothing is built and the activity finishes at once.
     */
    protected open fun redirectBeforeUi(): Boolean = false

    /** Set when [redirectBeforeUi] handed the request on: no UI, no teardown. */
    private var redirected = false

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        if (redirectBeforeUi()) {
            redirected = true
            return
        }
        setContentView(R.layout.activity_pane)
        applyEdgeToEdge(findViewById(R.id.root))

        // Network places restore from the store before the panes build their
        // roots list; the warm-up runs on its own pool (never the main thread).
        NetSession.load(this)
        // Sort-on-arrival rules: (re)start their watcher service if any exist.
        if (!isPicker()) SorterService.sync(this)

        toolbar = findViewById(R.id.toolbar)
        setSupportActionBar(toolbar)
        toolbar.title = getString(if (isPicker()) R.string.picker_title_open else R.string.app_name)
        // The menu is the support action bar's own (`onCreateOptionsMenu`): a
        // direct `toolbar.inflateMenu` here was replaced by the AppCompat
        // delegate when the options panel was created, so on a device the
        // toolbar showed no overflow button at all — no way to add a place.

        panes = findViewById(R.id.panes)
        destinationBar = findViewById(R.id.destination_bar)
        destinationText = findViewById(R.id.destination_text)
        pickerBar = findViewById(R.id.picker_bar)
        pickerSummary = findViewById(R.id.picker_summary)
        pickerConfirm = findViewById(R.id.picker_confirm)

        // Settings "Hidden files at start" (round 5): a fresh browser start only.
        if (!isPicker() && savedInstanceState == null) {
            prefs.showHidden = dev.blazer.files.logic.SettingsRules.hiddenAtStart(prefs.hiddenAtStart, prefs.showHidden)
        }
        settingsSeen = prefs.settingsStamp
        settingsLook = settingsLookNow()

        val fm = supportFragmentManager
        paneA = fm.findFragmentByTag(TAG_A) as? PaneFragment
            ?: PaneFragment.newInstance(0, initialPath(), isPicker()).also {
                fm.beginTransaction().add(R.id.pane_a, it, TAG_A).commitNow()
            }
        val restoredB = fm.findFragmentByTag(TAG_B) as? PaneFragment
        paneB = restoredB ?: PaneFragment.newInstance(1, initialPath(), isPicker()).also {
            fm.beginTransaction().add(R.id.pane_b, it, TAG_B).commitNow()
        }
        // Pane B opens on the desktop's home (plan 2026-11-30-network-places):
        // the phone on the left, comrade on the right.  A picker keeps its own
        // initial folder, and a restored pane keeps where it was.  There is no
        // fallback folder — an unreachable comrade says so in the pane and shows
        // its reason, instead of silently opening a local path that looks the
        // same as the remote one.
        if (!isPicker() && restoredB == null) {
            paneB.startAt(PathBytes.of(NetPlaces.COMRADE.panePath()), Core.KIND_NET)
        }

        val dual = prefs.paneMode == 2 ||
            (prefs.paneMode == 0 && resources.configuration.orientation == Configuration.ORIENTATION_LANDSCAPE)
        panes.setDual(dual)
        panes.showPane(activePane, false)

        wireStrip()
        renderDestinationBar()
        if (isPicker()) {
            // A picker must not offer destructive actions (review S5).
            for (id in intArrayOf(
                R.id.strip_copy,
                R.id.strip_move,
                R.id.strip_paste,
                R.id.strip_rename,
                R.id.strip_delete,
                R.id.strip_share,
            )) {
                findViewById<View>(id).visibility = View.GONE
            }
            if (destinationBar != null) destinationBar.visibility = View.GONE
            pickerBar.visibility = View.VISIBLE
            pickerConfirm.setOnClickListener { finishPick() }
            findViewById<View>(R.id.picker_cancel).setOnClickListener { cancelPick() }
            setupPicker()
        } else {
            ensureStorageAccess()
            ensureNotificationPermission()
            // Back (BackRules): the destination bar, then the active pane
            // (search, ticks, up the tree); at the top the framework's Back
            // leaves.  The picker keeps the framework's Back (cancel the pick).
            onBackPressedDispatcher.addCallback(this, object : OnBackPressedCallback(true) {
                override fun handleOnBackPressed() {
                    if (destinationMode) {
                        destinationMode = false
                        renderDestinationBar()
                        return
                    }
                    if (activeFragment().handleBack()) return
                    isEnabled = false
                    onBackPressedDispatcher.onBackPressed()
                    isEnabled = true
                }
            })
        }
    }

    override fun onCreateOptionsMenu(menu: Menu): Boolean {
        menuInflater.inflate(R.menu.pane, menu)
        if (isPicker()) {
            // A picker shows the places but does not edit them: adding a place
            // is the browser's job, so its menu item stays out here.
            menu.removeItem(R.id.menu_add_place)
            menu.removeItem(R.id.menu_sorter)
            // A picker returns what the caller asked for: no bulk ticks that
            // could turn a one-file request into several files of any type.
            menu.removeItem(R.id.menu_select_pattern)
            menu.removeItem(R.id.menu_select_invert)
            // Recent locations belong to the browser (a picker never records them).
            menu.removeItem(R.id.menu_recent)
            // The Settings page belongs to the browser (round 5).
            menu.removeItem(R.id.menu_settings)
        }
        return true
    }

    override fun onOptionsItemSelected(item: MenuItem): Boolean = when (item.itemId) {
        R.id.menu_display -> { showDisplayDialog(); true }
        R.id.menu_theme -> { showThemeDialog(); true }
        R.id.menu_sort -> { showSortDialog(); true }
        R.id.menu_panes -> { togglePaneLayout(); true }
        R.id.menu_holo -> { showHoloDialog(); true }
        R.id.menu_add_place -> { showPlaceDialog(); true }
        R.id.menu_select_pattern -> { if (!isPicker()) showPatternDialog(); true }
        R.id.menu_select_invert -> { if (!isPicker()) activeFragment().invertSelection(); true }
        R.id.menu_sorter -> { sorter().showRules(); true }
        R.id.menu_recent -> { if (!isPicker()) showRecentDialog(); true }
        R.id.menu_settings -> { if (!isPicker()) openSettings(); true }
        else -> super.onOptionsItemSelected(item)
    }

    override fun onStart() {
        super.onStart()
        Transfers.addListener(this)
        NetSession.addListener(this)
        // Warm-up runs in the picker too (plan 2026-11-30-network-places): a
        // picker shows the places, and an unreachable host must say so (or ask
        // for its key) instead of silently listing nothing.  The host-key dialog
        // below is the picker's as well — a picker never accepts a key silently.
        NetSession.warmUp()
        // A paste job can finish and be evicted while this screen is stopped;
        // then no replay can match it, so drop a marker whose job is gone.
        // A finished cut paste clears the cut even when its finish was missed
        // (Transfers keeps the outcome of the last evicted jobs).
        FileClipboard.releaseStalePaste(
            isLive = { Transfers.find(it)?.isActive == true },
            endedAs = { id -> Transfers.find(id)?.state ?: Transfers.outcome(id)?.state },
        )
        updatePasteVisibility()
    }

    override fun onResume() {
        super.onResume()
        resumed = true
        applySettings()
        showNextQuestion()
    }

    override fun onPause() {
        resumed = false
        super.onPause()
    }

    override fun onStop() {
        Transfers.removeListener(this)
        NetSession.removeListener(this)
        super.onStop()
    }

    override fun onDestroy() {
        // A card's checksum reader and its 200 ms poll must not outlive the
        // screen (a destroyed activity does not always dismiss its dialogs).
        for (run in checksumRuns.toList()) run.stop()
        checksumRuns.clear()
        if (redirected) {
            // Nothing was built (and the pane's open questions are not ours).
            super.onDestroy()
            return
        }
        if (isFinishing) {
            // Leaving the app for good: end every open question so no worker
            // stays parked (review R1).
            for (pending in Transfers.pendingQuestions()) {
                Transfers.answer(
                    pending.jobId,
                    pending.question.questionId,
                    Answers.dismissBit(pending.question),
                    false,
                )
            }
        } else {
            // A recreate() (theme, dark mode, row size) or a configuration
            // change: the question is state, not an event.  Drop the dialog
            // WITHOUT answering it; the new instance re-shows it (review F8).
            questionDialog?.setOnDismissListener(null)
            questionDialog?.setOnCancelListener(null)
        }
        questionDialog?.dismiss()
        questionDialog = null
        hostKeyDialog?.dismiss()
        hostKeyDialog = null
        progressDialog?.dismiss()
        super.onDestroy()
    }

    override fun onConfigurationChanged(newConfig: Configuration) {
        super.onConfigurationChanged(newConfig)
        val dual = prefs.paneMode == 2 ||
            (prefs.paneMode == 0 && newConfig.orientation == Configuration.ORIENTATION_LANDSCAPE)
        panes.setDual(dual)
    }

    // ------------------------------------------------------------------
    // picker hooks (overridden by PickActivity)

    protected open fun isPicker(): Boolean = false
    protected open fun initialPath(): String = PaneFragment.DEFAULT_DIR
    protected open fun setupPicker() {}
    protected open fun pickerAllowsNewFolder(): Boolean = false
    protected open fun finishPick() {}
    protected open fun cancelPick() {
        setResult(RESULT_CANCELED)
        finish()
    }

    protected fun activeFragment(): PaneFragment = if (activePane == 0) paneA else paneB

    /**
     * The pane an action applies to: the one that holds the selection, else the
     * active pane.  Ticking in A and then touching B used to act on B's older
     * selection (review F6).
     */
    protected fun actingFragment(): PaneFragment {
        val active = activeFragment()
        if (active.selectedItems().isNotEmpty()) return active
        return panes().firstOrNull { it !== active && it.selectedItems().isNotEmpty() } ?: active
    }

    protected fun panes(): List<PaneFragment> = listOf(paneA, paneB)

    // ------------------------------------------------------------------
    // runtime permissions (review R5)

    private fun ensureStorageAccess() {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.R) return
        if (Environment.isExternalStorageManager()) return
        AlertDialog.Builder(this)
            .setTitle(R.string.app_name)
            .setMessage("All-files access is needed to browse shared storage.")
            .setPositiveButton("Open settings") { _, _ ->
                runCatching {
                    startActivity(
                        Intent(
                            Settings.ACTION_MANAGE_APP_ALL_FILES_ACCESS_PERMISSION,
                            Uri.parse("package:$packageName"),
                        )
                    )
                }
            }
            .setNegativeButton(R.string.action_cancel, null)
            .show()
    }

    private fun ensureNotificationPermission() {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU) return
        if (checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS) == PackageManager.PERMISSION_GRANTED) return
        if (prefs.notificationAsked) return
        prefs.notificationAsked = true
        requestPermissions(arrayOf(Manifest.permission.POST_NOTIFICATIONS), REQ_NOTIFICATIONS)
    }

    // ------------------------------------------------------------------
    // strip

    private fun wireStrip() {
        findViewById<View>(R.id.strip_up).setOnClickListener { actingFragment().up() }
        findViewById<View>(R.id.strip_sort).setOnClickListener { showSortDialog() }
        findViewById<View>(R.id.strip_refresh).setOnClickListener { actingFragment().refresh() }
        findViewById<View>(R.id.strip_new).setOnClickListener { onNewFolderRequested(actingFragment()) }
        findViewById<View>(R.id.strip_copy).setOnClickListener { onCopyRequested(actingFragment(), false) }
        findViewById<View>(R.id.strip_copy).setOnLongClickListener { enterDestination(actingFragment(), false); true }
        findViewById<View>(R.id.strip_move).setOnClickListener { onCopyRequested(actingFragment(), true) }
        findViewById<View>(R.id.strip_move).setOnLongClickListener { enterDestination(actingFragment(), true); true }
        findViewById<View>(R.id.strip_paste).setOnClickListener { onPasteRequested(actingFragment()) }
        findViewById<View>(R.id.strip_rename).setOnClickListener { onRenameRequested(actingFragment()) }
        findViewById<View>(R.id.strip_delete).setOnClickListener { onDeleteRequested(actingFragment()) }
        findViewById<View>(R.id.strip_properties).setOnClickListener { onPropertiesRequested(actingFragment()) }
        findViewById<View>(R.id.strip_share).setOnClickListener { onShareRequested(actingFragment(), null) }
        findViewById<View>(R.id.strip_search).setOnClickListener { onSearchRequested(actingFragment()) }
        findViewById<View>(R.id.strip_hidden).setOnClickListener { onHiddenToggled(actingFragment()) }
        findViewById<View>(R.id.strip_select_all).setOnClickListener {
            val pane = actingFragment()
            if (pane.selectedItems().isEmpty()) pane.selectAllVisible() else pane.clearSelection()
        }
        // Long press: the other selection actions (select by pattern, invert);
        // never in the picker.
        if (!isPicker()) {
            findViewById<View>(R.id.strip_select_all).setOnLongClickListener { showSelectionActions(); true }
        }
        findViewById<View>(R.id.strip_switch).setOnClickListener { onPaneSwiped() }
        // Round 5: Grid/List for the active pane (its own mode, kept until pressed again).
        findViewById<View>(R.id.strip_view).setOnClickListener {
            val pane = activeFragment()
            pane.setGridMode(!pane.isGridMode())
            renderViewButton()
        }
        renderViewButton()
        updatePasteVisibility()
    }

    /**
     * The Grid/List strip button names the mode it switches the active pane
     * TO.  Read from the pane itself (its mode is known from its onCreate,
     * before its view exists).
     */
    private fun renderViewButton() {
        val grid = activeFragment().isGridMode()
        findViewById<android.widget.ImageView>(R.id.strip_view_icon)
            .setImageResource(if (grid) R.drawable.ic_daemon_list else R.drawable.ic_daemon_grid)
        findViewById<android.widget.TextView>(R.id.strip_view_label)
            .setText(if (grid) R.string.action_view_list else R.string.action_view_grid)
    }

    // ------------------------------------------------------------------
    // Settings page (round 5): ui/SettingsActivity, browser only

    /** [Prefs.settingsStamp] applied last, and the look the activity was built with. */
    private var settingsSeen = -1L
    private var settingsLook: List<Int> = emptyList()

    /** The strip's children in the layout's default order, read once before any reordering. */
    private var stripDefault: List<View>? = null

    private val settingsLauncher = registerForActivityResult(
        androidx.activity.result.contract.ActivityResultContracts.StartActivityForResult(),
    ) { result ->
        if (isPicker()) return@registerForActivityResult
        when (result.data?.getStringExtra(SettingsActivity.EXTRA_ACTION)) {
            SettingsActivity.ACTION_ADD_PLACE -> showPlaceDialog()
        }
    }

    override fun onFontsChanged() {
        if (!::paneA.isInitialized || !::paneB.isInitialized) return
        for (p in panes()) p.fontsChanged()
    }

    private fun settingsLookNow(): List<Int> = listOf(prefs.theme, prefs.rowHeight, prefs.textSize)

    private fun openSettings() {
        if (isPicker()) return
        settingsLauncher.launch(android.content.Intent(this, SettingsActivity::class.java))
    }

    /**
     * Applies what the Settings page changed, on resume (the panes apply their
     * own part in [PaneFragment.applySettings]).  Theme and sizes need a new
     * activity, like the menu dialogs do.
     */
    private fun applySettings() {
        if (redirected || prefs.settingsStamp == settingsSeen) return
        settingsSeen = prefs.settingsStamp
        if (settingsLookNow() != settingsLook) {
            recreate()
            return
        }
        if (isPicker()) return
        val dual = prefs.paneMode == 2 ||
            (prefs.paneMode == 0 && resources.configuration.orientation == Configuration.ORIENTATION_LANDSCAPE)
        panes.setDual(dual)
        panes.showPane(activePane, false)
        updatePasteVisibility()
    }

    /**
     * The owner's strip order and hidden items, dividers at the default
     * layout's group boundaries, Paste only with a clipboard ([StripItems],
     * [dev.blazer.files.logic.StripPlan]); never in a picker.
     */
    private fun applyStripSettings() {
        if (isPicker()) return
        val grid = findViewById<LinearLayout>(R.id.strip_grid) ?: return
        // The default layout is read once: an item added to the strip later is
        // never dropped, and a divider never travels with a reordered item.
        val layout = stripDefault ?: StripItems.children(grid).also { stripDefault = it }
        StripItems.apply(grid, layout, prefs.stripOrder) { key ->
            key != dev.blazer.files.logic.StripPlan.PASTE || !FileClipboard.isEmpty()
        }
    }

    // ------------------------------------------------------------------
    // pane host

    override fun onPaneTouched(index: Int) {
        if (activePane != index) {
            activePane = index
            if (!panes.dual) panes.showPane(index, true)
            renderDestinationBar()
            renderViewButton()
        }
        if (destinationMode) {
            destinationText.text = getString(
                R.string.transfer_destination,
                activeFragment().currentDirOrNull()?.let { Core.displayPath(it.display) }
                    ?: getString(R.string.grid_places),
            )
        }
    }

    override fun onPaneSwiped() {
        activePane = 1 - activePane
        panes.showPane(activePane, !panes.dual)
        renderDestinationBar()
        renderViewButton()
    }

    /**
     * Copy and Cut now only fill the clipboard; Paste sends it wherever the
     * user is.  A long press still picks a destination up front
     * ([enterDestination]), which stays the old direct copy/move path.
     */
    override fun onCopyRequested(source: PaneFragment, move: Boolean) {
        if (isPicker()) return
        val targets = source.selectedItems()
        if (targets.isEmpty()) {
            toast(getString(R.string.picker_none))
            return
        }
        if (move && refuseArchiveSources(targets)) return
        if (move && refuseImmichSources(source, targets)) return
        source.jobSourcesAsync(targets) { sources ->
            if (sources == null) return@jobSourcesAsync
            FileClipboard.put(targets, sources, move)
            val count = if (move) R.plurals.clipboard_cut else R.plurals.clipboard_copied
            toast(resources.getQuantityString(count, targets.size, targets.size))
            source.clearSelection()
            updatePasteVisibility()
        }
    }

    /**
     * The New button: in a picker it keeps its one old meaning (a folder, only
     * when the pick allows one); elsewhere it first asks which kind of entry.
     *
     * A network place is read-only for the **picker** until the write path exists
     * (task 6), so both kinds are refused there — see [refuseNewEntryInPlace],
     * which also guards the job submission itself.  The browser's own New is
     * untouched: its job engine may write to a place.
     */
    override fun onNewFolderRequested(source: PaneFragment) {
        // The grid's root tiles: no folder to create in.
        if (source.refuseNoFolder()) return
        if (isPicker()) {
            if (!pickerAllowsNewFolder()) return
            if (refuseNewEntryInPlace(source)) return
            promptNewEntry(source, directory = true)
            return
        }
        val items = arrayOf(
            getString(R.string.action_new_folder),
            getString(R.string.action_new_file),
        )
        val here = source.currentLocation()
        if (here.isImmich) {
            // Immich: a folder in Albums is a new album; files arrive by copy.
            if (ImmichRules.acceptsFolders(here.path.display)) promptNewEntry(source, directory = true)
            else toast(ImmichRules.NO_PASTE_HERE)
            return
        }
        if (here.isReadOnly) {
            toast(getString(R.string.archive_read_only))
            return
        }
        AlertDialog.Builder(this)
            .setTitle(R.string.action_new)
            .setItems(items) { _, which -> promptNewEntry(source, directory = which == 0) }
            .setNegativeButton(R.string.action_cancel, null)
            .show()
    }

    /**
     * True (and told) when a new entry may not be made where [source] stands.
     *
     * **Picker only.**  The picker's New button used to bypass the create gate:
     * `mkdir` on a network location is a real directory on the server, and a
     * place has no provider root that advertises create until task 6.  The test is
     * the location's kind (a place path can look exactly like a local one) plus
     * the place's published create flag, asked at the point the job would be
     * submitted — so a folder and a file cannot diverge, and no dialog is the only
     * guard.
     *
     * The browser keeps its own write path: only the provider/picker surface is
     * read-only until task 6, so a New folder in a place from [FilesActivity]
     * submits its job exactly as before.
     */
    private fun refuseNewEntryInPlace(source: PaneFragment): Boolean {
        if (!isPicker()) return false
        if (source.currentLocation().kind != Core.KIND_NET) return false
        val place = source.currentPlace()
        if (place != null && DocUri.netCreateAllowed(place)) return false
        toast(getString(R.string.error_generic))
        return true
    }

    /**
     * Asks for one name and starts the mkdir / create-file job for it.  The
     * dialog closes only once the job succeeded: a name the folder already has
     * (its listing, then the core's own answer) or an invalid one keeps the
     * dialog with the typed text and an inline error, and cancelling the
     * system-path warning leaves it open too ([NameDialogRules]).
     */
    private fun promptNewEntry(source: PaneFragment, directory: Boolean) {
        val titleRes = if (directory) R.string.action_new_folder else R.string.action_new_file
        val input = EditText(this)
        input.hint = getString(titleRes)
        input.setSingleLine(true)
        val dialog = AlertDialog.Builder(this)
            .setTitle(titleRes)
            .setView(input)
            .setPositiveButton(R.string.action_ok, null)
            .setNegativeButton(R.string.action_cancel, null)
            .create()
        dialog.setOnShowListener {
            val ok = dialog.getButton(AlertDialog.BUTTON_POSITIVE)
            ok.setOnClickListener {
                val name = input.text.toString().trim()
                if (!EntryNames.isValid(name)) {
                    input.error = getString(R.string.name_invalid)
                    return@setOnClickListener
                }
                if (refuseNewEntryInPlace(source)) {
                    // A picker in a place whose root advertises no create: nothing
                    // is submitted (the browser never reaches this).
                    dialog.dismiss()
                    return@setOnClickListener
                }
                val location = source.currentLocation()
                val nameBytes = name.toByteArray(Charsets.UTF_8)
                if (NameDialogRules.taken(nameBytes, { source.nameExists(location.path, it) })) {
                    input.error = getString(R.string.name_exists)
                    return@setOnClickListener
                }
                val path = location.child(nameBytes)
                if (refuseNetWithoutPlace(path)) return@setOnClickListener
                // One submit: OK stays off from the first valid tap until the
                // warning is cancelled or the job has answered.
                ok.isEnabled = false
                refuseIfHardBlocked(
                    listOf(path),
                    if (directory) R.string.action_new_folder else R.string.action_new_file,
                    onCancelled = { ok.isEnabled = true },
                ) {
                    // The second argument is the native target: the NEW
                    // entry's own location, never its parent directory.
                    val job = if (directory) {
                        Transfers.mkdir(this, path.toBridge(), path.path)
                    } else {
                        Transfers.createFile(this, path.toBridge(), path.path)
                    }
                    if (job <= 0) {
                        input.error = Core.lastError()
                        ok.isEnabled = true
                    } else {
                        awaitNameJob(job, dialog, input)
                    }
                }
            }
        }
        dialog.show()
    }

    /** Name dialogs waiting for their job's answer, by job id. */
    private val nameJobs = LinkedHashMap<Long, (Transfers.Job?) -> Unit>()

    /**
     * Keep [dialog] open (OK disabled) until [job] has finished, then close it
     * on success or put the core's "exists" / "invalid" answer on [input].
     */
    private fun awaitNameJob(job: Long, dialog: AlertDialog, input: EditText) {
        val ok = dialog.getButton(AlertDialog.BUTTON_POSITIVE)
        ok.isEnabled = false
        input.error = null
        nameJobs[job] = { j ->
            ok.isEnabled = true
            val after = if (j == null) {
                // Evicted before this dialog looked: its kept outcome, or
                // "unknown" — a success that was not observed is not reported.
                val o = Transfers.outcome(job)
                NameDialogRules.afterEvicted(
                    known = o != null,
                    failed = o?.state == JobSnapshot.STATE_FAILED,
                    cancelled = o?.state == JobSnapshot.STATE_CANCELLED,
                    errorCode = o?.lastErrorCode ?: 0,
                )
            } else {
                NameDialogRules.after(
                    finished = !j.isActive,
                    failed = j.state == JobSnapshot.STATE_FAILED,
                    cancelled = j.state == JobSnapshot.STATE_CANCELLED,
                    errorCode = j.lastErrorCode,
                )
            }
            when (after) {
                NameDialogRules.After.EXISTS -> input.error = getString(R.string.name_exists)
                NameDialogRules.After.INVALID -> input.error = getString(R.string.name_invalid)
                NameDialogRules.After.UNKNOWN -> {
                    input.error = getString(R.string.name_result_unknown)
                    activeFragment().refresh()
                }
                else -> if (dialog.isShowing) dialog.dismiss()
            }
        }
        dialog.setOnDismissListener { nameJobs.remove(job) }
        checkNameJobs()
    }

    /** Answer every name dialog whose job has finished (or was forgotten). */
    private fun checkNameJobs() {
        if (nameJobs.isEmpty()) return
        for (id in nameJobs.keys.toList()) {
            val job = Transfers.find(id)
            if (job != null && job.isActive) continue
            nameJobs.remove(id)?.invoke(job)
        }
    }

    override fun onRenameRequested(source: PaneFragment) {
        if (isPicker()) return
        val targets = source.selectedItems()
        if (targets.isEmpty()) {
            toast("Select exactly one item")
            return
        }
        if (refuseArchiveSources(targets)) return
        if (refuseImmichSources(source, targets)) return
        // Two or more ticked: batch rename (one folder only).
        if (targets.size >= 2) {
            showBatchRename(source, targets)
            return
        }
        val target = targets[0]
        val input = EditText(this)
        input.setText(target.name)
        input.setSingleLine(true)
        val dialog = AlertDialog.Builder(this)
            .setTitle(R.string.action_rename)
            .setView(input)
            .setPositiveButton(R.string.action_ok, null)
            .setNegativeButton(R.string.action_cancel, null)
            .create()
        dialog.setOnShowListener {
            val ok = dialog.getButton(AlertDialog.BUTTON_POSITIVE)
            ok.setOnClickListener {
                val name = input.text.toString().trim()
                if (!EntryNames.isValid(name)) {
                    input.error = getString(R.string.name_invalid)
                    return@setOnClickListener
                }
                // An unedited field means "keep the name": nothing to do (the
                // display string may be lossy, so it is never sent back, F20).
                if (name == target.name) {
                    dialog.dismiss()
                    return@setOnClickListener
                }
                val newName = name.toByteArray(Charsets.UTF_8)
                if (NameDialogRules.taken(newName, { source.nameExists(target.parent, it) }, target.nameBytes)) {
                    input.error = getString(R.string.name_exists)
                    return@setOnClickListener
                }
                // The name dialog stays under the confirmation: Cancel there
                // returns to it with the typed name.  One submit: OK stays off
                // from the first valid tap until the confirmation is cancelled,
                // the sources are refused or the job has answered.
                ok.isEnabled = false
                confirmDestructive(
                    R.string.action_rename,
                    listOf(target),
                    R.string.action_rename,
                    onCancelled = { ok.isEnabled = true },
                ) {
                    source.jobSourcesAsync(listOf(target)) { sources ->
                        if (sources == null) {
                            ok.isEnabled = true
                            return@jobSourcesAsync
                        }
                        val job = Transfers.rename(this, sources[0], target.pathBytes, newName)
                        if (job <= 0) {
                            input.error = Core.lastError()
                            ok.isEnabled = true
                        } else {
                            source.clearSelection()
                            awaitNameJob(job, dialog, input)
                        }
                    }
                }
            }
        }
        dialog.show()
    }

    // ------------------------------------------------------------------
    // batch rename (round 4, logic/BatchRename.kt)

    /**
     * Batch rename: pattern (`{name}` `{ext}` `{n}`), counter start + zero
     * padding, optional find -> replace (plain or RegEx), a live preview old
     * -> new where every collision is red and blocks OK.  Runs as one
     * operation: the renames go through the normal rename job one after the
     * other, and the end says which were renamed and which not.  Never
     * overwrites (collisions block, and the core refuses an existing name).
     */
    private fun showBatchRename(source: PaneFragment, targets: List<SelectionEntry>) {
        if (isPicker()) return
        val parent = targets[0].parent
        if (targets.any { it.parent != parent }) {
            toast(getString(R.string.batch_rename_one_folder))
            return
        }
        // A name that is not text cannot be put through a text pattern.
        if (targets.any { !String(it.nameBytes, Charsets.UTF_8).toByteArray(Charsets.UTF_8).contentEquals(it.nameBytes) }) {
            toast(getString(R.string.batch_rename_not_text))
            return
        }
        val folder = source.locationAt(parent)
        if (folder.isReadOnly) {
            toast(readOnlyText(folder))
            return
        }
        val model = source.listingModelOf(parent)
        // Folder order: the order the rows are shown in.
        val position = HashMap<Int, Int>()
        model?.order?.forEachIndexed { pos, entry -> if (entry >= 0) position[entry] = pos }
        val ordered = targets.sortedBy { t -> position[t.entry]?.takeIf { t.stillValid() } ?: Int.MAX_VALUE }
        val items = ordered.map { BatchRename.Item(it.name, it.isDir) }
        val smb = folder.isNet && folder.netSpec?.startsWith("smb://") == true
        val ci = BatchRename.caseInsensitiveFolder(folder.kind, parent.display) || smb

        fun field(hintRes: Int, value: String, number: Boolean = false) = EditText(this).apply {
            setSingleLine(true)
            hint = getString(hintRes)
            setText(value)
            if (number) inputType = InputType.TYPE_CLASS_NUMBER or InputType.TYPE_NUMBER_FLAG_SIGNED
        }
        val pattern = field(R.string.batch_rename_pattern, "{name}{ext}")
        val find = field(R.string.batch_rename_find, "")
        val replace = field(R.string.batch_rename_replace, "")
        val regex = CheckBox(this).apply { text = getString(R.string.batch_rename_regex) }
        val start = field(R.string.batch_rename_start, "1", number = true)
        val pad = field(R.string.batch_rename_pad, "0", number = true).apply {
            inputType = InputType.TYPE_CLASS_NUMBER
        }
        val status = dev.blazer.files.ui.TextFonts.body(TextView(this), dev.blazer.files.logic.TextRoles.Element.DIALOG_TEXT).apply {
            textSize = 12f
            setTextColor(themeColor(R.attr.blazerTextSecondary))
        }
        val numbers = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            addView(start, LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f))
            addView(pad, LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f))
        }
        var lines: List<BatchRename.Line> = emptyList()
        val previewAdapter = object : android.widget.BaseAdapter() {
            override fun getCount(): Int = lines.size
            override fun getItem(position: Int): Any = lines[position]
            override fun getItemId(position: Int): Long = position.toLong()
            override fun getView(position: Int, convertView: View?, parent: ViewGroup?): View {
                val line = lines[position]
                val tv = (convertView as? TextView) ?: TextView(this@PaneActivity).apply {
                    textSize = 12f
                    setPadding(dp(4), dp(3), dp(4), dp(3))
                }
                val why = when (line.problem) {
                    BatchRename.Problem.UNCHANGED -> "  " + getString(R.string.batch_rename_unchanged)
                    BatchRename.Problem.INVALID -> "  " + getString(R.string.name_invalid)
                    BatchRename.Problem.TOO_LONG -> "  " + getString(R.string.batch_rename_too_long)
                    BatchRename.Problem.DUPLICATE_IN_BATCH -> "  " + getString(R.string.batch_rename_twice)
                    BatchRename.Problem.EXISTS -> "  " + getString(R.string.name_exists)
                    null -> when (line.warning) {
                        BatchRename.Warning.SMB_CHARS -> "  " + getString(R.string.batch_rename_smb_chars)
                        null -> ""
                    }
                }
                tv.text = "${line.old}  →  ${line.new}$why"
                tv.setTextColor(
                    when {
                        line.blocks -> themeColor(R.attr.blazerDanger)
                        line.warning != null -> 0xFFE0A030.toInt() // amber: shown, not blocking
                        line.problem != null -> themeColor(R.attr.blazerTextSecondary)
                        else -> themeColor(R.attr.blazerText)
                    }
                )
                return tv
            }
        }
        val preview = android.widget.ListView(this).apply { adapter = previewAdapter }
        val box = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(dp(20), dp(4), dp(20), 0)
            addView(pattern)
            addView(TextView(this@PaneActivity).apply {
                text = getString(R.string.batch_rename_help)
                textSize = 11f
                setTextColor(themeColor(R.attr.blazerTextSecondary))
            })
            addView(numbers)
            addView(find)
            addView(replace)
            addView(regex)
            addView(TextView(this@PaneActivity).apply {
                text = getString(R.string.batch_rename_replace_help)
                textSize = 11f
                setTextColor(themeColor(R.attr.blazerTextSecondary))
            })
            // Search hits whose folder is not listed: only their own names are
            // known, so other files' names are checked by the core at run time.
            if (model == null) addView(TextView(this@PaneActivity).apply {
                text = getString(R.string.batch_rename_unlisted)
                textSize = 11f
                setTextColor(themeColor(R.attr.blazerTextSecondary))
            })
            addView(status)
            addView(preview, LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, dp(220)))
        }
        val dialog = AlertDialog.Builder(this)
            .setTitle(getString(R.string.batch_rename_title, targets.size))
            .setView(box)
            .setPositiveButton(R.string.action_rename, null)
            .setNegativeButton(R.string.action_cancel, null)
            .create()

        // The preview runs on the dialog's own thread, never on Core.io (whose
        // two threads serve every listing).  The RegEx runs in Rust's
        // linear-time engine (logic/RegexRename.kt), so a preview always ends;
        // only the newest request is applied.
        val previewThread = java.util.concurrent.Executors.newSingleThreadExecutor { r ->
            Thread(r, "blazer-rename-preview").apply { isDaemon = true }
        }
        val engine = RegexRename.Engine { names, find, rep ->
            RegexRename.decode(
                NativeBridge.nativeRegexRename(
                    RegexRename.encodeNames(names),
                    names.size,
                    find.toByteArray(Charsets.UTF_8),
                    rep.toByteArray(Charsets.UTF_8),
                ),
                names.size,
            )
        }
        var generation = 0
        var current: BatchRename.Result.Preview? = null
        // Every name of the folder (hidden ones too), decoded once, on the
        // preview's IO thread (a large folder is not decoded on the main thread).
        val existing: List<String> by lazy {
            model?.let { m -> (0 until m.entryCount).map { m.name(it) } } ?: items.map { it.name }
        }
        fun spec() = BatchRename.Spec(
            pattern.text.toString(),
            find.text.toString(),
            replace.text.toString(),
            regex.isChecked,
            start.text.toString().toIntOrNull() ?: 1,
            (pad.text.toString().toIntOrNull() ?: 0).coerceIn(0, BatchRename.MAX_PAD),
        )
        val recompute = Runnable {
            val gen = ++generation
            val s = spec()
            dialog.getButton(AlertDialog.BUTTON_POSITIVE)?.isEnabled = false
            if (previewThread.isShutdown) return@Runnable
            previewThread.execute {
                val result = runCatching { BatchRename.preview(s, items, existing, ci, engine, smb) }
                    .getOrElse { BatchRename.Result.BadInput(it.message ?: "error") }
                Core.main {
                    if (gen != generation || !dialog.isShowing) return@main
                    when (result) {
                        is BatchRename.Result.BadInput -> {
                            current = null
                            status.text = result.message
                            status.setTextColor(themeColor(R.attr.blazerDanger))
                            lines = emptyList()
                        }
                        is BatchRename.Result.Preview -> {
                            current = result
                            lines = result.lines
                            val n = result.changes.size
                            val bad = result.lines.count { it.blocks }
                            status.text = if (bad > 0) getString(R.string.batch_rename_blocked, bad)
                            else resources.getQuantityString(R.plurals.batch_rename_count, n, n)
                            status.setTextColor(themeColor(if (bad > 0) R.attr.blazerDanger else R.attr.blazerTextSecondary))
                        }
                    }
                    previewAdapter.notifyDataSetChanged()
                    dialog.getButton(AlertDialog.BUTTON_POSITIVE)?.isEnabled =
                        current?.let { !it.blocked && it.changes.isNotEmpty() } == true
                }
            }
        }
        val watcher = object : android.text.TextWatcher {
            override fun beforeTextChanged(s: CharSequence?, a: Int, b: Int, c: Int) {}
            override fun onTextChanged(s: CharSequence?, a: Int, b: Int, c: Int) {}
            override fun afterTextChanged(s: android.text.Editable?) {
                main.removeCallbacks(recompute)
                main.postDelayed(recompute, 150)
            }
        }
        for (f in listOf(pattern, find, replace, start, pad)) f.addTextChangedListener(watcher)
        regex.setOnCheckedChangeListener { _, _ -> main.removeCallbacks(recompute); main.post(recompute) }
        dialog.setOnShowListener {
            val ok = dialog.getButton(AlertDialog.BUTTON_POSITIVE)
            ok.isEnabled = false
            recompute.run()
            ok.setOnClickListener {
                val plan = current ?: return@setOnClickListener
                if (plan.blocked || plan.changes.isEmpty()) return@setOnClickListener
                val byName = ordered.associateBy { it.name }
                val jobs = plan.changes.mapNotNull { line -> byName[line.old]?.let { it to line.new } }
                ok.isEnabled = false
                confirmDestructive(
                    R.string.action_rename,
                    jobs.map { it.first },
                    R.string.action_rename,
                    onCancelled = { ok.isEnabled = true },
                ) {
                    source.jobSourcesAsync(jobs.map { it.first }) { sources ->
                        if (sources == null || sources.size != jobs.size) {
                            ok.isEnabled = true
                            return@jobSourcesAsync
                        }
                        dialog.dismiss()
                        source.clearSelection()
                        runBatchRename(source, jobs.mapIndexed { i, (entry, name) -> Triple(entry, sources[i], name) })
                    }
                }
            }
        }
        dialog.setOnDismissListener {
            main.removeCallbacks(recompute)
            generation++
            previewThread.shutdown()
        }
        dialog.show()
    }

    /**
     * Runs the renames one after the other through the rename job and reports
     * once at the end: renamed old -> new, and not renamed with the reason.
     * "Stop" ends it after the rename that is running.
     */
    private fun runBatchRename(source: PaneFragment, work: List<Triple<SelectionEntry, ByteArray, String>>) {
        val done = ArrayList<String>()
        val failed = ArrayList<String>()
        var stopped = false
        val bar = ProgressBar(this, null, android.R.attr.progressBarStyleHorizontal).apply {
            max = work.size
            setPadding(dp(24), dp(12), dp(24), dp(12))
        }
        val progress = AlertDialog.Builder(this)
            .setTitle(getString(R.string.batch_rename_running, work.size))
            .setView(bar)
            .setCancelable(false)
            .setNegativeButton(R.string.batch_rename_stop) { _, _ -> stopped = true }
            .show()

        fun finish() {
            if (progress.isShowing) progress.dismiss()
            source.refresh()
            if (isFinishing) return
            val skipped = work.size - done.size - failed.size
            val text = StringBuilder()
            text.append(resources.getQuantityString(R.plurals.batch_rename_done, done.size, done.size, work.size))
            if (failed.isNotEmpty()) {
                text.append("\n\n").append(getString(R.string.batch_rename_failed_head, failed.size)).append('\n')
                failed.forEach { text.append("• ").append(it).append('\n') }
            }
            if (skipped > 0) text.append("\n").append(getString(R.string.batch_rename_skipped, skipped)).append('\n')
            if (done.isNotEmpty()) {
                text.append("\n").append(getString(R.string.batch_rename_done_head)).append('\n')
                done.forEach { text.append("• ").append(it).append('\n') }
            }
            AlertDialog.Builder(this)
                .setTitle(R.string.action_rename)
                .setMessage(text.toString().trimEnd())
                .setPositiveButton(R.string.action_ok, null)
                .show()
        }

        fun step(i: Int) {
            if (i >= work.size || stopped || isFinishing) {
                finish()
                return
            }
            bar.progress = i
            val (entry, location, newName) = work[i]
            val job = Transfers.rename(this, location, entry.pathBytes, newName.toByteArray(Charsets.UTF_8))
            if (job <= 0) {
                failed.add("${entry.name}: ${Core.lastError()}")
                step(i + 1)
                return
            }
            val poll = object : Runnable {
                override fun run() {
                    val j = Transfers.find(job)
                    if (j != null && j.isActive) {
                        main.postDelayed(this, 150)
                        return
                    }
                    val state = j?.state ?: Transfers.outcome(job)?.state
                    val code = j?.lastErrorCode ?: Transfers.outcome(job)?.lastErrorCode ?: 0
                    when {
                        state == JobSnapshot.STATE_DONE && (j?.errors ?: 0L) == 0L ->
                            done.add("${entry.name} → $newName")
                        state == null -> failed.add("${entry.name}: ${getString(R.string.name_result_unknown)}")
                        code == NameDialogRules.ERR_EXISTS -> failed.add("${entry.name}: ${getString(R.string.name_exists)}")
                        else -> failed.add("${entry.name}: ${j?.errorText ?: getString(R.string.batch_rename_error)}")
                    }
                    step(i + 1)
                }
            }
            main.postDelayed(poll, 100)
        }
        step(0)
    }

    override fun onDeleteRequested(source: PaneFragment) {
        if (isPicker()) return
        val targets = source.selectedItems()
        if (targets.isEmpty()) {
            toast(getString(R.string.picker_none))
            return
        }
        if (refuseArchiveSources(targets)) return
        if (refuseImmichSources(source, targets)) return
        confirmDestructive(R.string.action_delete, targets) { startDelete(source, targets) }
    }

    private fun startDelete(source: PaneFragment, targets: List<SelectionEntry>) {
        source.jobSourcesAsync(targets) { sources ->
            if (sources == null) return@jobSourcesAsync
            val job = Transfers.delete(this, sources, targets.first().pathBytes)
            if (job <= 0) {
                toast(Core.lastError())
            } else {
                showProgress()
                source.clearSelection()
            }
        }
    }

    // ------------------------------------------------------------------
    // destructive-action confirmations (review R6, N4, N5, N6)

    /** The second "system path" dialog: one decision, on the canonical path. */
    private fun hardBlocked(path: String): Boolean =
        dev.blazer.files.logic.PathDanger.hardBlocked(path, applicationInfo.dataDir)

    /**
     * Delete / move / rename / overwrite on a path outside the user's own
     * storage gets the strong dialog (every full path, `root:` marked), and a
     * path on the hard list gets a second confirmation that names it.
     */
    /**
     * A confirmation whose positive button is destructive: red text, so the
     * danger colour marks every "this removes something" tap.
     */
    private fun dangerConfirm(
        titleRes: Int,
        message: String,
        positiveRes: Int,
        onCancelled: () -> Unit = {},
        onConfirmed: () -> Unit,
    ): AlertDialog {
        var confirmed = false
        val dialog = AlertDialog.Builder(this)
            .setTitle(titleRes)
            .setMessage(message)
            .setPositiveButton(positiveRes) { _, _ ->
                confirmed = true
                onConfirmed()
            }
            .setNegativeButton(R.string.action_cancel, null)
            .create()
        // Cancel, Back or a tap outside: every way out but the positive one.
        dialog.setOnDismissListener { if (!confirmed) onCancelled() }
        dialog.setOnShowListener {
            dialog.getButton(AlertDialog.BUTTON_POSITIVE)
                .setTextColor(themeColor(R.attr.blazerDanger))
        }
        dialog.show()
        return dialog
    }

    private fun confirmDestructive(
        titleRes: Int,
        targets: List<SelectionEntry>,
        positiveRes: Int = R.string.action_delete,
        onCancelled: () -> Unit = {},
        onConfirmed: () -> Unit,
    ) {
        // ONE decision (PathDanger.grade, on both where a name sits and what it
        // points at) covers delete, rename and the sources of a move (N4/N5/N6,
        // S5).  Review 14 (M3): the plan ALWAYS has at least the ordinary
        // dialog — including for a path in the user's own storage — so the job
        // can never start without a confirmation; a system path adds its
        // stronger dialogs on top.
        val plan = dev.blazer.files.logic.DeleteConfirm.plan(
            titleRes,
            R.string.root_confirm_title,
            targets,
            applicationInfo.dataDir,
        )
        fun step(i: Int) {
            if (i >= plan.size) {
                onConfirmed()
                return
            }
            val s = plan[i]
            dangerConfirm(s.titleRes, s.message, positiveRes, onCancelled) { step(i + 1) }
        }
        step(0)
    }

    private fun refuseIfHardBlocked(
        paths: List<dev.blazer.files.logic.PaneLocation>,
        positiveRes: Int = R.string.action_delete,
        onCancelled: () -> Unit = {},
        then: () -> Unit,
    ) {
        val hard = paths.filter { hardBlocked(it.path.display) }
        if (hard.isEmpty()) {
            then()
            return
        }
        val names = hard.joinToString("\n") { it.label() }
        dangerConfirm(
            R.string.root_confirm_title,
            "This is a system path. Changing it can break the phone:\n\n$names",
            positiveRes,
            onCancelled,
            then,
        )
    }

    // ------------------------------------------------------------------
    // copy / move

    private fun enterDestination(source: PaneFragment, move: Boolean) {
        if (source.selectedItems().isEmpty()) {
            toast(getString(R.string.picker_none))
            return
        }
        if (move && refuseArchiveSources(source.selectedItems())) return
        if (move && refuseImmichSources(source, source.selectedItems())) return
        destinationMode = true
        destinationMove = move
        destinationSource = source
        // Move focus to the other pane; the user navigates it.
        onPaneSwiped()
        renderDestinationBar()
    }

    private fun renderDestinationBar() {
        destinationBar.visibility = if (destinationMode) View.VISIBLE else View.GONE
        if (!destinationMode) return
        destinationText.text = getString(
            R.string.transfer_destination,
            activeFragment().currentLocationOrNull()?.label() ?: getString(R.string.grid_places),
        )
        findViewById<Button>(R.id.destination_ok).text = getString(R.string.action_use_folder)
        findViewById<Button>(R.id.destination_ok).setOnClickListener {
            val source = destinationSource ?: return@setOnClickListener
            val targets = source.selectedItems()
            if (targets.isEmpty()) {
                destinationMode = false
                renderDestinationBar()
                return@setOnClickListener
            }
            // The destination pane is the one on screen now; its location is
            // one value with its own kind (review R3).
            val destPane = activeFragment()
            if (destPane.refuseNoFolder()) return@setOnClickListener
            if (destPane.currentLocation().isReadOnly) {
                toast(readOnlyText(destPane.currentLocation()))
                return@setOnClickListener
            }
            destinationMode = false
            renderDestinationBar()
            confirmTransfer(source, destPane, targets, destPane.currentLocation(), destinationMove)
        }
        findViewById<Button>(R.id.destination_cancel).setOnClickListener {
            destinationMode = false
            renderDestinationBar()
        }
    }

    /**
     * Asks before a copy or move: how many, from where (every folder, `root:`
     * marked) and to exactly where (review F6).
     */
    private fun confirmTransfer(
        source: PaneFragment,
        destPane: PaneFragment,
        targets: List<SelectionEntry>,
        dest: dev.blazer.files.logic.PaneLocation,
        move: Boolean,
    ) {
        val verb = if (move) getString(R.string.action_move) else getString(R.string.action_copy)
        val message = transferMessage(targets, dest)
        val dialog = AlertDialog.Builder(this)
            .setTitle(verb)
            .setMessage(message)
            .setPositiveButton(verb) { _, _ ->
                transferGate(move, targets, dest) { startTransfer(source, targets, dest, move) }
            }
            .setNegativeButton(R.string.action_cancel, null)
            .show()
        // Planned size: the sources as the job would get them.  A selection
        // the job could not use is refused here already (toast), so the
        // dialog goes instead of offering a copy that cannot start.
        source.jobSourcesAsync(targets) { sources ->
            if (sources == null) dialog.dismiss() else showPlannedSize(dialog, message, sources)
        }
    }

    /**
     * Shows the planned size of a copy/move under [base] in [dialog] while it
     * is open (round 4): the core counts [sources] on its own thread, bounded
     * (50,000 entries / 2 s, then "more than"), and the count stops when the
     * dialog goes away.  Polled on main; the core does no I/O on this thread.
     */
    private fun showPlannedSize(dialog: AlertDialog, base: String, sources: List<ByteArray>) {
        if (isFinishing || !dialog.isShowing || sources.isEmpty()) return
        // One count per dialog.  The core refuses a new one while too many
        // older counts are stuck in a backend call: then "size unknown".
        val id = NativeBridge.nativePrescanStart(Core.ctx, sources.toTypedArray(), 0, 0)
        if (id <= 0) {
            dialog.setMessage(base + "\n" + getString(R.string.planned_unknown))
            return
        }
        dialog.setMessage(base + "\n" + getString(R.string.planned_counting))
        var stopped = false
        fun stop() {
            if (stopped) return
            stopped = true
            NativeBridge.nativePrescanFree(id)
        }
        dialog.setOnDismissListener { stop() }
        val poll = object : Runnable {
            override fun run() {
                if (stopped) return
                val p = PlannedSize.decode(NativeBridge.nativePrescanPoll(id))
                if (p == null) {
                    stop()
                    return
                }
                val line = plannedSizeText(p) ?: getString(R.string.planned_unknown)
                if (dialog.isShowing) dialog.setMessage(base + "\n" + line)
                if (p.running) main.postDelayed(this, 150) else stop()
            }
        }
        main.postDelayed(poll, 60)
    }

    /** The confirm dialog's size line, or null when the count failed. */
    private fun plannedSizeText(p: PlannedSize): String? {
        val items = p.files + p.dirs
        val text = when {
            p.running -> getString(R.string.planned_counting_so_far, items, Format.size(p.bytes))
            p.state != PlannedSize.DONE -> return null
            p.complete -> {
                val files = resources.getQuantityString(R.plurals.planned_files, p.files.coerceAtMost(Int.MAX_VALUE.toLong()).toInt(), p.files)
                if (p.dirs == 0L) {
                    getString(R.string.planned_total_files, files, Format.size(p.bytes))
                } else {
                    val dirs = resources.getQuantityString(R.plurals.planned_folders, p.dirs.coerceAtMost(Int.MAX_VALUE.toLong()).toInt(), p.dirs)
                    getString(R.string.planned_total, files, dirs, Format.size(p.bytes))
                }
            }
            else -> getString(R.string.planned_more_than, items, Format.size(p.bytes))
        }
        return if (p.unreadable > 0) text + " " + getString(R.string.planned_unreadable, p.unreadable) else text
    }

    /**
     * The checks every copy/move passes before it is submitted — a first
     * submit and a "Retry these" alike: a move's sources get the confirmation
     * a Delete gets (N4: the same ONE decision, PathDanger.grade, root sources
     * at least the strong dialog), and a destination on the hard list the
     * system-path dialog.
     */
    private fun transferGate(
        move: Boolean,
        sources: List<SelectionEntry>,
        dest: dev.blazer.files.logic.PaneLocation,
        then: () -> Unit,
    ) {
        val verb = if (move) R.string.action_move else R.string.action_copy
        val go: () -> Unit = {
            if (hardBlocked(dest.path.display)) refuseIfHardBlocked(listOf(dest), verb) { then() } else then()
        }
        if (move) confirmDestructive(R.string.action_move, sources, R.string.action_move) { go() } else go()
    }

    /**
     * How many, from where (every folder, `root:` marked) and to exactly where
     * (review F6).  One builder so a paste says the same thing a copy does.
     */
    private fun transferMessage(
        targets: List<SelectionEntry>,
        dest: dev.blazer.files.logic.PaneLocation,
    ): String {
        val folders = targets.map { it.parent.display }.distinct()
        return buildString {
            append(resources.getQuantityString(R.plurals.transfer_items_selected, targets.size, targets.size)).append('\n')
            if (folders.size == 1) {
                val rootSource = targets.any { it.kind == 2 }
                append("from ").append(if (rootSource) "root:" + folders[0] else folders[0])
            } else {
                append("from ${folders.size} folders")
            }
            append('\n').append("to   ").append(dest.label())
        }
    }

    private fun startTransfer(
        source: PaneFragment,
        targets: List<SelectionEntry>,
        dest: dev.blazer.files.logic.PaneLocation,
        move: Boolean,
    ) {
        if (refuseNetWithoutPlace(dest)) return
        source.jobSourcesAsync(targets) { sources ->
            if (sources == null || isFinishing) return@jobSourcesAsync
            val isDir = targets.map { it.isDir }
            val job = Transfers.copy(this, sources, dest.toBridge(), dest.path, move)
            if (job <= 0) {
                toast(Core.lastError())
                return@jobSourcesAsync
            }
            Transfers.noteArchive(job, sources.firstOrNull { isArchiveLocation(it) })
            Transfers.noteRetry(job, RetryRules.Spec(move, sources, isDir, dest.toBridge(), dest.path, null))
            source.clearSelection()
            showProgress()
        }
    }

    /**
     * Sends the clipboard into [dest].  Everything here is decided on the
     * resolved sources and the destination's own location value, never on a
     * display string.
     */
    private fun onPasteRequested(dest: PaneFragment) {
        if (isPicker()) return
        if (FileClipboard.hasPendingPaste()) {
            toast(getString(R.string.clipboard_paste_busy)); return
        }
        val snap = FileClipboard.snapshot()
        if (snap == null) {
            // Nothing to paste: make sure the item is not left showing.
            updatePasteVisibility()
            return
        }
        // The grid's root tiles: the folder shown last is hidden, never a target.
        if (dest.refuseNoFolder()) return
        val place = dest.currentLocation()
        if (refuseNetWithoutPlace(place)) return
        if (place.isReadOnly) {
            toast(readOnlyText(place)); return
        }
        if (snap.move && FileClipboard.allLiveIn(place.path)) {
            toast(getString(R.string.clipboard_already_here)); return
        }
        if (FileClipboard.wouldNestInto(place.path)) {
            toast(getString(R.string.clipboard_nested)); return
        }
        val submit: () -> Unit = submit@{
            if (isFinishing || FileClipboard.hasPendingPaste()) return@submit
            val isDir = snap.entries.map { it.isDir }
            val job = Transfers.copy(this, snap.sources, place.toBridge(), place.path, snap.move)
            if (job <= 0) {
                toast(Core.lastError())
            } else {
                Transfers.noteArchive(job, snap.sources.firstOrNull { isArchiveLocation(it) })
                Transfers.noteRetry(
                    job,
                    RetryRules.Spec(snap.move, snap.sources, isDir, place.toBridge(), place.path, snap.generation),
                )
                FileClipboard.markPasteSubmitted(job, snap.generation)
                updatePasteVisibility()
                showProgress()
            }
        }
        // Same shape as confirmTransfer: a system destination asks first.
        val verb = if (snap.move) R.string.action_move else R.string.action_copy
        val go: () -> Unit = {
            if (hardBlocked(place.path.display)) {
                refuseIfHardBlocked(listOf(place), verb) { submit() }
            } else {
                submit()
            }
        }
        val message = transferMessage(snap.entries, place)
        val dialog = AlertDialog.Builder(this)
            .setTitle(verb)
            .setMessage(message)
            .setPositiveButton(verb) { _, _ ->
                if (snap.move) confirmDestructive(R.string.action_move, snap.entries, R.string.action_move) { go() } else go()
            }
            .setNegativeButton(R.string.action_cancel, null)
            .show()
        showPlannedSize(dialog, message, snap.sources)
    }

    /**
     * True (and told) when [loc] is a network folder whose place the pane can
     * no longer name: the bridge needs the place's spec for it, and asking for
     * it crashed the app (paste, 2026-12-23 06:14, `PaneLocation.toBridge`).
     */
    private fun refuseNetWithoutPlace(loc: dev.blazer.files.logic.PaneLocation): Boolean {
        if (!loc.isNet || loc.netSpec != null) return false
        android.util.Log.w("blazer-pane", "network location without a place: ${loc.path.display}")
        toast(getString(R.string.net_no_place_spec))
        return true
    }

    /** Paste is offered only when there is something to paste, and never in a picker. */
    private fun updatePasteVisibility() {
        if (isPicker()) {
            findViewById<View>(R.id.strip_paste).visibility = View.GONE
            return
        }
        // Paste showing or not moves the group dividers and the "never empty"
        // fallback, so the whole strip plan runs (cheap: children re-added
        // only when the order changes).
        applyStripSettings()
    }

    // ------------------------------------------------------------------
    // sorter (step 4)

    private fun localFolderOf(pane: PaneFragment): String? {
        val loc = pane.currentLocationOrNull() ?: return null
        return if (loc.kind == Core.KIND_LOCAL) loc.path.display else null
    }

    private fun sorter(): SorterUi = SorterUi(
        this,
        activeFolder = { localFolderOf(activeFragment()) },
        otherFolder = { panes().firstOrNull { it !== activeFragment() }?.let { localFolderOf(it) } },
        showProgress = { showProgress() },
    )

    /** Both panes list again (after an undo moved files back). */
    fun refreshPanes() {
        paneA.refresh()
        paneB.refresh()
    }

    // ------------------------------------------------------------------
    // archives (step 4)

    /** True (and told) when any of [targets] lives inside an archive: read-only. */
    private fun refuseArchiveSources(targets: List<SelectionEntry>): Boolean {
        if (targets.none { it.kind == Core.KIND_ARCHIVE }) return false
        toast(getString(R.string.archive_read_only))
        return true
    }

    // ------------------------------------------------------------------
    // Immich

    /**
     * Open one file in another app: a `content://` URI of our own provider
     * (local storage, Termux/root, SFTP/SMB, Immich streamed with ranged
     * reads), READ granted, WRITE only where the provider row is writable.
     * [chooser] = "Open with…": always the chooser, never a default app.
     */
    override fun onOpenRequested(source: PaneFragment, row: Row, chooser: Boolean) {
        // Pictures, text and Markdown open in the built-in viewers (2026-12-24);
        // "Open with…" ([chooser]) always offers the other apps.
        if (!chooser && !isPicker()) {
            val launch = source.viewerLaunchFor(row)
            if (launch != null) {
                when (launch.kind) {
                    dev.blazer.files.logic.ViewerRules.Kind.IMAGE ->
                        dev.blazer.files.ui.viewer.ImageViewerActivity.start(this, launch.items, launch.index)
                    else -> dev.blazer.files.ui.viewer.TextViewerActivity.start(this, launch.items[launch.index])
                }
                return
            }
        }
        val target = source.openTargetOf(row) ?: return
        startView(target, row.name(), chooser)
    }

    /**
     * Share the [row] (row menu) or the ticked files (strip): ACTION_SEND for
     * one, ACTION_SEND_MULTIPLE for several, our provider's URIs in
     * EXTRA_STREAM and in ClipData, READ granted.  Files only.
     */
    override fun onShareRequested(source: PaneFragment, row: Row?) {
        if (isPicker()) return
        val targets = ArrayList<PaneFragment.OpenTarget>()
        if (row != null) {
            targets.add(source.openTargetOf(row) ?: return)
        } else {
            val selected = source.selectedItems()
            OpenRules.shareProblem(selected.map { it.isDir }, selected.map { it.kind })?.let {
                toast(it)
                return
            }
            for (item in selected) targets.add(source.openTargetOf(item.pathBytes, item.kind, item.name) ?: return)
        }
        val mime = OpenRules.commonMime(targets.map { it.mime })
        val uris = ArrayList(targets.map { it.uri })
        val send = if (uris.size == 1) {
            Intent(Intent.ACTION_SEND).putExtra(Intent.EXTRA_STREAM, uris[0])
        } else {
            Intent(Intent.ACTION_SEND_MULTIPLE).putParcelableArrayListExtra(Intent.EXTRA_STREAM, uris)
        }
        send.type = mime
        // The grant travels with ClipData (EXTRA_STREAM alone is not granted
        // on every path through the chooser).
        val clip = ClipData(ClipDescription(null, arrayOf(mime)), ClipData.Item(uris[0]))
        for (i in 1 until uris.size) clip.addItem(ClipData.Item(uris[i]))
        send.clipData = clip
        send.addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
        try {
            startActivity(Intent.createChooser(send, getString(R.string.action_share)))
        } catch (e: android.content.ActivityNotFoundException) {
            toast(getString(R.string.open_no_app))
        } catch (e: SecurityException) {
            toast(getString(R.string.open_not_possible))
        }
    }

    private fun startView(target: PaneFragment.OpenTarget, title: String, chooser: Boolean) {
        var flags = Intent.FLAG_GRANT_READ_URI_PERMISSION
        if (target.writable) flags = flags or Intent.FLAG_GRANT_WRITE_URI_PERMISSION
        val view = Intent(Intent.ACTION_VIEW)
            .setDataAndType(target.uri, target.mime)
            .addFlags(flags)
        if (packageManager.queryIntentActivities(view, 0).isEmpty()) {
            toast(getString(R.string.open_no_app))
            return
        }
        try {
            startActivity(if (chooser) Intent.createChooser(view, title) else view)
        } catch (e: android.content.ActivityNotFoundException) {
            toast(getString(R.string.open_no_app))
        } catch (e: SecurityException) {
            toast(getString(R.string.open_not_possible))
        }
    }

    /**
     * Copy the ticked Immich files into an album the owner picks from the
     * server's list.  Inside one server this is no transfer at all: the core
     * only tells Immich the album (`copy_native`), and an asset already in
     * the album stays as it is.
     */
    override fun onAddToAlbumRequested(source: PaneFragment) {
        val targets = source.selectedItems().filter { !it.isDir }
        if (targets.isEmpty()) {
            toast(getString(R.string.picker_none))
            return
        }
        val here = source.locationAt(targets.first().parent)
        if (!here.isImmich) return
        val albums = PaneLocation(Core.KIND_NET, PathBytes.of(ImmichRules.ALBUMS), here.netSpec)
        Core.net {
            val id = NativeBridge.nativeList(Core.ctx, albums.toBridge(), 0, false, false)
            val bytes = if (id > 0) NativeBridge.nativeListBytes(Core.ctx, id) else null
            if (id > 0) NativeBridge.nativeListFree(Core.ctx, id)
            val error = if (bytes == null) Core.lastError() else null
            val names = bytes?.let { b ->
                val model = dev.blazer.files.wire.ListingModel(b)
                (0 until model.positions).mapNotNull { pos ->
                    val e = model.entryIndexAt(pos)
                    if (e >= 0 && model.isDir(e)) model.nameBytes(e) else null
                }
            }
            Core.main {
                if (isFinishing) return@main
                when {
                    names == null -> toast(error ?: getString(R.string.error_generic))
                    names.isEmpty() -> toast(getString(R.string.immich_no_albums))
                    else -> AlertDialog.Builder(this)
                        .setTitle(R.string.immich_albums_title)
                        .setItems(names.map { String(it, Charsets.UTF_8) }.toTypedArray()) { _, which ->
                            startTransfer(source, targets, albums.child(names[which]), false)
                        }
                        .setNegativeButton(R.string.action_cancel, null)
                        .show()
                }
            }
        }
    }

    /**
     * True (and told) when any of [targets] is on an Immich place: nothing on
     * the server is deleted, renamed or moved from this app.
     */
    private fun refuseImmichSources(source: PaneFragment, targets: List<SelectionEntry>): Boolean {
        if (targets.none { it.kind == Core.KIND_NET && source.locationAt(it.parent).isImmich }) return false
        toast(ImmichRules.NO_CHANGES)
        return true
    }

    /** The refusal text for a read-only destination. */
    private fun readOnlyText(location: PaneLocation): String =
        if (location.isImmich) ImmichRules.NO_PASTE_HERE else getString(R.string.archive_read_only)

    private fun isArchiveLocation(bytes: ByteArray): Boolean =
        bytes.isNotEmpty() && bytes[0].toInt() == Core.KIND_ARCHIVE

    private fun passwordField(hintRes: Int): EditText = EditText(this).apply {
        inputType = InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_VARIATION_PASSWORD
        hint = getString(hintRes)
    }

    /**
     * Compress: the ticked items into one new archive in the folder of the
     * first one.  Name, format (the four the core can write) and, for zip, an
     * optional password — a password zip only to phone storage, because the
     * core can only encrypt into a seekable local file.
     */
    override fun onCompressRequested(source: PaneFragment) {
        if (isPicker()) return
        val targets = source.selectedItems()
        if (targets.isEmpty()) {
            toast(getString(R.string.picker_none))
            return
        }
        val folder = source.locationAt(targets.first().parent)
        if (folder.isReadOnly) {
            toast(getString(R.string.archive_read_only))
            return
        }
        val formats = ArchiveFormats.Pack.values()
        val base = if (targets.size == 1) {
            val t = targets[0]
            if (t.isDir) t.name else t.name.substringBeforeLast('.').ifEmpty { t.name }
        } else {
            folder.path.name.ifEmpty { "archive" }
        }
        val box = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(dp(24), dp(12), dp(24), dp(4))
        }
        val name = EditText(this).apply {
            hint = getString(R.string.archive_name)
            setSingleLine(true)
            setText(ArchiveFormats.proposedName(base, formats[0]))
        }
        val spinner = Spinner(this).apply {
            adapter = ArrayAdapter(
                this@PaneActivity,
                android.R.layout.simple_spinner_dropdown_item,
                formats.map { it.label },
            )
        }
        val password = passwordField(R.string.archive_password_optional)
        box.addView(dev.blazer.files.ui.TextFonts.body(TextView(this), dev.blazer.files.logic.TextRoles.Element.DIALOG_TEXT).apply {
            text = getString(R.string.archive_compress_to, getString(R.string.picker_many, targets.size), folder.label())
        })
        box.addView(name)
        box.addView(dev.blazer.files.ui.TextFonts.body(TextView(this), dev.blazer.files.logic.TextRoles.Element.DIALOG_TEXT).apply { text = getString(R.string.archive_format) })
        box.addView(spinner)
        box.addView(password)
        spinner.onItemSelectedListener = object : AdapterView.OnItemSelectedListener {
            override fun onItemSelected(parent: AdapterView<*>?, view: View?, position: Int, id: Long) {
                val f = formats[position]
                name.setText(ArchiveFormats.withExtension(name.text.toString(), f))
                password.visibility = if (f.takesPassword) View.VISIBLE else View.GONE
                if (!f.takesPassword) password.setText("")
            }

            override fun onNothingSelected(parent: AdapterView<*>?) {}
        }
        val dialog = AlertDialog.Builder(this)
            .setTitle(R.string.archive_compress)
            .setView(box)
            .setPositiveButton(R.string.action_ok, null)
            .setNegativeButton(R.string.action_cancel, null)
            .create()
        dialog.setOnShowListener {
            dialog.getButton(AlertDialog.BUTTON_POSITIVE).setOnClickListener {
                val format = formats[spinner.selectedItemPosition]
                val fileName = ArchiveFormats.withExtension(name.text.toString().trim(), format)
                if (!EntryNames.isValid(fileName)) {
                    name.error = getString(R.string.error_generic)
                    return@setOnClickListener
                }
                val pw = password.text.toString().takeIf { format.takesPassword && it.isNotEmpty() }
                if (pw != null && folder.kind != Core.KIND_LOCAL) {
                    password.error = getString(R.string.archive_password_local_only)
                    return@setOnClickListener
                }
                dialog.dismiss()
                val output = folder.child(fileName.toByteArray(Charsets.UTF_8))
                source.jobSourcesAsync(targets) { sources ->
                    if (sources == null) return@jobSourcesAsync
                    val job = Transfers.pack(
                        this, sources, output.toBridge(), output.path, ArchiveFormats.packExtra(format, pw),
                    )
                    if (job <= 0) {
                        toast(Core.lastError())
                        return@jobSourcesAsync
                    }
                    Transfers.noteArchive(job, sources.firstOrNull { isArchiveLocation(it) })
                    source.clearSelection()
                    showProgress()
                }
            }
        }
        dialog.show()
    }

    /**
     * Extract one archive into a NEW folder named after it — next to it, or in
     * the other pane's current folder.  Never into an existing folder's top
     * level: the files land together and conflicts still ask.
     */
    override fun onExtractRequested(source: PaneFragment, entry: SelectionEntry, toOtherPane: Boolean) {
        if (isPicker()) return
        val base = if (toOtherPane) {
            val other = panes().first { it !== source }
            if (other.refuseNoFolder()) return
            other.currentLocation()
        } else {
            source.locationAt(entry.parent)
        }
        if (base.isReadOnly) {
            toast(getString(R.string.archive_read_only))
            return
        }
        val folderName = ArchiveFormats.extractFolderName(entry.name)
        val target = base.child(folderName.toByteArray(Charsets.UTF_8))
        AlertDialog.Builder(this)
            .setTitle(if (toOtherPane) R.string.archive_extract_other else R.string.archive_extract_here)
            .setMessage(getString(R.string.archive_extract_to, entry.name, target.label()))
            .setPositiveButton(R.string.action_ok) { _, _ ->
                refuseIfHardBlocked(listOf(target), R.string.action_copy) {
                    source.jobSourcesAsync(listOf(entry)) { sources ->
                        if (sources == null) return@jobSourcesAsync
                        fun submit(password: String?): Long {
                            val job = Transfers.extract(this, sources, target.toBridge(), target.path, password)
                            if (job <= 0) {
                                toast(Core.lastError())
                            } else {
                                // A password-required failure asks once and re-runs.
                                Transfers.noteArchive(job, null) { pw -> submit(pw) }
                                showProgress()
                            }
                            return job
                        }
                        submit(null)
                    }
                }
            }
            .setNegativeButton(R.string.action_cancel, null)
            .show()
    }

    /** An extract that failed for want of a password: ask once, then re-run it. */
    private fun offerPasswordRetry(job: Transfers.Job) {
        val retry = job.retryWithPassword ?: return
        job.retryWithPassword = null
        val input = passwordField(R.string.archive_password)
        AlertDialog.Builder(this)
            .setTitle(R.string.archive_password)
            .setMessage(R.string.archive_password_needed)
            .setView(input)
            .setPositiveButton(R.string.archive_password_use) { _, _ ->
                val pw = input.text.toString()
                if (pw.isNotEmpty()) retry(pw)
            }
            .setNegativeButton(R.string.action_cancel, null)
            .show()
    }

    override fun onPropertiesRequested(source: PaneFragment) {
        val target = source.actionTargets().firstOrNull() ?: return
        showProperties(source, target)
    }

    override fun onSortRequested(source: PaneFragment) {
        showSortDialog()
    }

    override fun onHiddenToggled(source: PaneFragment) {
        val show = !prefs.showHidden
        prefs.showHidden = show
        paneA.setShowHidden(show)
        paneB.setShowHidden(show)
        toast(if (show) getString(R.string.sort_show_hidden) else "Hidden files off")
    }

    override fun onSearchRequested(source: PaneFragment) {
        if (source.refuseNoFolder()) return
        val input = EditText(this)
        input.setSingleLine(true)
        input.inputType = InputType.TYPE_CLASS_TEXT
        input.hint = getString(R.string.action_search)
        val dialog = AlertDialog.Builder(this)
            .setTitle(R.string.action_search)
            .setView(input)
            .setPositiveButton(R.string.action_search) { _, _ ->
                val q = input.text.toString()
                if (q.isNotBlank()) source.startSearch(q)
            }
            .setNeutralButton(R.string.action_cancel, null)
            .setNegativeButton(R.string.picker_none) { _, _ -> source.cancelSearch() }
            .create()
        dialog.show()
    }

    // ------------------------------------------------------------------
    // dialogs

    /** Select by pattern / invert selection (long press on "All"). */
    private fun showSelectionActions() {
        if (isPicker()) return
        val items = arrayOf(getString(R.string.select_by_pattern), getString(R.string.select_invert))
        AlertDialog.Builder(this)
            .setItems(items) { _, which ->
                if (which == 0) showPatternDialog() else activeFragment().invertSelection()
            }
            .show()
    }

    /**
     * One text field: `*` / `?` wildcards (whole name, any case), else a
     * substring.  Ticks the matching rows of the active pane's current folder;
     * the dialog stays open when nothing matched.
     */
    private fun showPatternDialog() {
        if (isPicker()) return
        val pane = activeFragment()
        if (pane.refuseNoFolder()) return
        // It matches the CURRENT folder's rows only (the path bar's folder),
        // not other folders' rows the tree shows: the dialog says which.
        val folder = pane.currentFolderTitle()
        val input = EditText(this)
        input.setSingleLine(true)
        input.hint = getString(R.string.select_pattern_hint)
        input.setText(lastPattern)
        input.setSelection(input.text.length)
        val where = dev.blazer.files.ui.TextFonts.body(TextView(this), dev.blazer.files.logic.TextRoles.Element.DIALOG_TEXT).apply {
            text = pane.currentLocation().label()
            textSize = 12f
            setTextColor(themeColor(R.attr.blazerTextSecondary))
        }
        val box = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(dp(24), dp(4), dp(24), 0)
            addView(where)
            addView(input)
        }
        val dialog = AlertDialog.Builder(this)
            .setTitle(getString(R.string.select_pattern_title, folder))
            .setView(box)
            .setPositiveButton(R.string.action_select, null)
            .setNegativeButton(R.string.action_cancel, null)
            .create()
        dialog.setOnShowListener {
            dialog.getButton(AlertDialog.BUTTON_POSITIVE).setOnClickListener {
                val pattern = input.text.toString()
                if (pattern.isBlank()) {
                    input.error = getString(R.string.select_pattern_hint)
                    return@setOnClickListener
                }
                lastPattern = pattern
                when (val n = pane.selectByPattern(pattern)) {
                    -1 -> dialog.dismiss()
                    0 -> input.error = getString(R.string.select_pattern_none, folder)
                    else -> {
                        toast(resources.getQuantityString(R.plurals.select_pattern_count, n, n))
                        dialog.dismiss()
                    }
                }
            }
        }
        dialog.show()
    }

    private var lastPattern = ""

    /**
     * Sort: the pane default (both panes), or — with "Remember for this
     * folder" — an order of the current folder's own (FolderSorts); "Clear"
     * drops it.  The picker has only the default (no per-folder actions).
     */
    private fun showSortDialog() {
        val pane = activeFragment()
        val keys = SettingsOptions.sortKeyLabels(this)
        val canRemember = !isPicker() && pane.currentFolderCanRemember()
        val own = if (canRemember) pane.currentFolderOrder() else null
        val current = own ?: FolderSorts.Order(prefs.sortKey, prefs.sortReverse)
        lateinit var dialog: AlertDialog
        val remember = CheckBox(this).apply {
            text = getString(R.string.sort_remember_folder, pane.currentFolderTitle())
            isChecked = own != null
        }
        val box = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(dp(20), dp(4), dp(20), 0)
        }
        if (own != null) {
            box.addView(dev.blazer.files.ui.TextFonts.body(TextView(this), dev.blazer.files.logic.TextRoles.Element.DIALOG_TEXT).apply {
                text = getString(
                    R.string.sort_folder_own,
                    keys[own.key] + if (own.reverse) " ↓" else " ↑",
                )
                textSize = 12f
                setTextColor(themeColor(R.attr.blazerIcon))
            })
        }
        if (canRemember) box.addView(remember)
        if (own != null) {
            box.addView(dev.blazer.files.ui.TextFonts.body(TextView(this), dev.blazer.files.logic.TextRoles.Element.DIALOG_TEXT).apply {
                text = getString(R.string.sort_folder_clear)
                textSize = 14f
                setTextColor(themeColor(R.attr.blazerIcon))
                setPadding(0, dp(8), 0, dp(8))
                setOnClickListener {
                    pane.setCurrentFolderOrder(null)
                    paneA.resortAll()
                    paneB.resortAll()
                    dialog.dismiss()
                }
            })
        }
        fun apply(order: FolderSorts.Order) {
            if (canRemember && remember.isChecked) {
                pane.setCurrentFolderOrder(order)
                paneA.resortAll()
                paneB.resortAll()
                return
            }
            // Unticked: this folder follows the default again.
            if (own != null) pane.setCurrentFolderOrder(null)
            prefs.sortKey = order.key
            prefs.sortReverse = order.reverse
            paneA.setSort(prefs.sortKey, prefs.sortReverse)
            paneB.setSort(prefs.sortKey, prefs.sortReverse)
        }
        val builder = AlertDialog.Builder(this)
            .setTitle(R.string.sort_title)
            .setSingleChoiceItems(keys, current.key) { d, which ->
                apply(FolderSorts.Order(which, current.reverse))
                d.dismiss()
            }
            .setPositiveButton(R.string.sort_reverse) { _, _ ->
                apply(FolderSorts.Order(current.key, !current.reverse))
            }
            .setNeutralButton(R.string.sort_show_hidden) { _, _ ->
                onHiddenToggled(activeFragment())
            }
            .setNegativeButton(R.string.action_cancel, null)
        if (box.childCount > 0) builder.setView(box)
        dialog = builder.create()
        dialog.show()
    }

    private fun showDisplayDialog() {
        val sizeLabels = arrayOf(
            getString(R.string.settings_small),
            getString(R.string.settings_medium),
            getString(R.string.settings_large),
        )
        val items = arrayOf(
            getString(R.string.settings_row_height),
            getString(R.string.settings_text_size),
            getString(
                R.string.settings_folder_counts,
                getString(if (prefs.folderCounts) R.string.settings_on else R.string.settings_off),
            ),
            getString(R.string.settings_grid_size, sizeLabels[prefs.gridTileSize]),
        )
        AlertDialog.Builder(this)
            .setTitle(R.string.settings_title)
            .setItems(items) { _, which ->
                when (which) {
                    0 -> showScaleDialog(true)
                    1 -> showScaleDialog(false)
                    2 -> {
                        prefs.folderCounts = !prefs.folderCounts
                        paneA.folderCountsChanged()
                        paneB.folderCountsChanged()
                    }
                    // Round 5: grid tile size, one global setting for every pane.
                    else -> AlertDialog.Builder(this)
                        .setTitle(R.string.settings_grid_size_title)
                        .setSingleChoiceItems(sizeLabels, prefs.gridTileSize) { dialog, size ->
                            prefs.gridTileSize = size
                            paneA.gridSizeChanged()
                            paneB.gridSizeChanged()
                            dialog.dismiss()
                        }
                        .setNegativeButton(R.string.action_cancel, null)
                        .show()
                }
            }
            .show()
    }

    private fun showScaleDialog(rowHeight: Boolean) {
        val labels = SettingsOptions.scaleLabels(this)
        val current = if (rowHeight) prefs.rowHeight else prefs.textSize
        AlertDialog.Builder(this)
            .setTitle(if (rowHeight) R.string.settings_row_height else R.string.settings_text_size)
            .setSingleChoiceItems(labels, current) { dialog, which ->
                if (rowHeight) prefs.rowHeight = which else prefs.textSize = which
                dialog.dismiss()
                recreate()
            }
            .setNegativeButton(R.string.action_cancel, null)
            .show()
    }

    private fun showThemeDialog() {
        val styles = SettingsOptions.themeStyles
        val labels = SettingsOptions.themeLabels(this, blurActive)
        val current = styles.indexOf(GlassPalette.styleOf(prefs.theme)).coerceAtLeast(0)
        AlertDialog.Builder(this)
            .setTitle(R.string.theme_title)
            .setSingleChoiceItems(labels, current) { dialog, which ->
                val style = styles[which]
                prefs.theme = GlassPalette.prefOf(style)
                BlazerActivity.applyNightMode(prefs.theme)
                dialog.dismiss()
                recreate()
            }
            .setNegativeButton(R.string.action_cancel, null)
            .show()
    }

    private fun showHoloDialog() {
        val labels = SettingsOptions.holoLabels(this)
        AlertDialog.Builder(this)
            .setTitle(R.string.theme_holo)
            .setSingleChoiceItems(labels, prefs.holoMode) { dialog, which ->
                prefs.holoMode = which
                val mode = HoloMode.ofPref(which)
                paneA.setHoloMode(mode)
                paneB.setHoloMode(mode)
                dialog.dismiss()
            }
            .setNegativeButton(R.string.action_cancel, null)
            .show()
    }

    // ------------------------------------------------------------------
    // network places

    /**
     * The add / edit dialog, after MaterialFiles' place editor: protocol, name,
     * `user@host[:port]`, the SMB domain, the password and the start folder
     * (`/path` for SFTP, `share[/path]` for SMB).
     *
     * The password is written through [PlaceStore.setSecret] and nowhere else:
     * it is never part of a place, a spec, a docId, a log line or a dialog
     * title, and the field hides what is typed.  An edit keeps the place's id,
     * so its secret is rewritten in place; an empty field on an edit keeps the
     * stored one.
     *
     * SFTP offers a password only — no key field: the app cannot read Termux's
     * key paths and the place model carries no identity path.
     */
    private fun showPlaceDialog(existing: Place? = null) {
        // The picker has no network place editor (see the menu guard in onCreate).
        if (isPicker()) return
        val protos = arrayOf(Proto.SFTP, Proto.SMB, Proto.IMMICH)
        val box = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(dp(24), dp(12), dp(24), dp(4))
        }
        val protoSpinner = Spinner(this).apply {
            adapter = ArrayAdapter(
                this@PaneActivity,
                android.R.layout.simple_spinner_dropdown_item,
                listOf(
                    getString(R.string.net_proto_sftp),
                    getString(R.string.net_proto_smb),
                    getString(R.string.net_proto_immich),
                ),
            )
            setSelection(protos.indexOf(existing?.proto ?: Proto.SFTP).coerceAtLeast(0))
        }
        val label = EditText(this).apply {
            hint = getString(R.string.net_place_label)
            existing?.let { setText(it.label) }
        }
        val address = EditText(this).apply {
            hint = getString(R.string.net_place_address)
            inputType = InputType.TYPE_CLASS_TEXT
            existing?.let { setText(authorityText(it)) }
        }
        val domain = EditText(this).apply {
            hint = getString(R.string.net_place_domain)
            inputType = InputType.TYPE_CLASS_TEXT
            existing?.domain?.let { setText(it) }
        }
        val password = EditText(this).apply {
            hint = getString(
                if (existing == null) R.string.net_place_password else R.string.net_place_password_keep
            )
            inputType = InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_VARIATION_PASSWORD
        }
        val start = EditText(this).apply {
            // Empty on a new place: the hint then says which folder is wanted
            // (`parseNewPlace` reads an empty SFTP folder as `/`).
            existing?.let { setText(it.relativePath) }
        }
        // SMB only: list the server's disk shares to pick from (our own NDR32
        // srvsvc client).  Typing the share by hand keeps working.
        val findShares = Button(this).apply { text = getString(R.string.net_find_shares) }
        box.addView(dev.blazer.files.ui.TextFonts.body(TextView(this), dev.blazer.files.logic.TextRoles.Element.DIALOG_TEXT).apply { text = getString(R.string.net_place_protocol) })
        box.addView(protoSpinner)
        for (view in listOf<View>(label, address, domain, password, start, findShares)) box.addView(view)

        val dialog = AlertDialog.Builder(this)
            .setTitle(if (existing == null) R.string.net_add_place else R.string.net_place_edit)
            .setView(box)
            .setPositiveButton(R.string.action_ok, null)
            .setNegativeButton(R.string.action_cancel, null)
            .create()

        /** Only the fields the chosen protocol has: SFTP has no domain. */
        var lastProto = protos[protoSpinner.selectedItemPosition]
        fun syncFields() {
            val proto = protos[protoSpinner.selectedItemPosition]
            val smb = proto == Proto.SMB
            val immich = proto == Proto.IMMICH
            // Immich: a server URL and an API key; no user, no folder.
            address.hint = getString(if (immich) R.string.net_place_immich_address else R.string.net_place_address)
            password.hint = getString(
                when {
                    immich && existing != null -> R.string.net_place_api_key_keep
                    immich -> R.string.net_place_api_key
                    existing == null -> R.string.net_place_password
                    else -> R.string.net_place_password_keep
                }
            )
            start.visibility = if (immich) View.GONE else View.VISIBLE
            if (!smb) {
                // Hide AND clear: a hidden field must not travel.  A leftover SMB
                // domain reached the parser and refused the very address on
                // screen ("an SFTP address cannot contain a backslash"), so the
                // SMB -> SFTP switch dead-ended on a field nobody could see.
                domain.setText("")
            }
            domain.visibility = if (smb) View.VISIBLE else View.GONE
            findShares.visibility = if (smb) View.VISIBLE else View.GONE
            start.hint = getString(if (smb) R.string.net_place_share else R.string.net_place_start)
            if (proto != lastProto) {
                // A port that was only the old protocol's default follows the
                // protocol; a port the owner typed stays.
                address.setText(
                    NetPlaces.addressForSwitch(address.text.toString(), lastProto, proto)
                )
                // The start folder has the old protocol's shape: an absolute
                // `/home/comrade` is a path on an SFTP server, and read as an
                // SMB share it would silently become share `home`.  Cleared, not
                // reinterpreted; the hint (set above) says what is wanted now.
                start.setText("")
            }
            lastProto = proto
        }
        protoSpinner.onItemSelectedListener = object : AdapterView.OnItemSelectedListener {
            override fun onItemSelected(parent: AdapterView<*>?, view: View?, position: Int, id: Long) =
                syncFields()

            override fun onNothingSelected(parent: AdapterView<*>?) = syncFields()
        }
        syncFields()

        findShares.setOnClickListener {
            val spec = NetPlaces.discoverySpec(address.text.toString(), domain.text.toString())
                .getOrElse { e ->
                    val target = if ((e as? PlaceError)?.field == PlaceField.DOMAIN) domain else address
                    target.error = e.message ?: getString(R.string.error_generic)
                    return@setOnClickListener
                }
            // The typed password, else (editing) the stored one; used for this
            // one login and never kept anywhere else.
            val secret = password.text?.toString()?.takeIf { it.isNotEmpty() }
                ?: existing?.let { PlaceStore.secret(this, it.id) }
            if (secret.isNullOrEmpty()) {
                password.error = getString(R.string.net_place_password)
                return@setOnClickListener
            }
            val host = spec.substringAfterLast('@').substringBeforeLast(':')
            findShares.isEnabled = false
            findShares.text = getString(R.string.net_finding_shares)
            Core.net {
                val bytes = NativeBridge.nativeSmbShares(
                    spec.toByteArray(Charsets.UTF_8),
                    secret.toByteArray(Charsets.UTF_8),
                )
                val error = if (bytes == null) Core.lastError() else null
                val found = bytes?.let {
                    runCatching { NetPlaces.sharesFromJson(String(it, Charsets.UTF_8)) }.getOrNull()
                }
                Core.main {
                    findShares.isEnabled = true
                    findShares.text = getString(R.string.net_find_shares)
                    if (!dialog.isShowing || isFinishing) return@main
                    when {
                        found == null -> toast(getString(R.string.net_shares_failed, error ?: "bad answer"))
                        found.isEmpty() -> toast(getString(R.string.net_shares_none))
                        else -> AlertDialog.Builder(this)
                            .setTitle(getString(R.string.net_shares_title, host))
                            .setItems(found.map { it.row }.toTypedArray()) { _, which ->
                                start.setText(NetPlaces.startWithShare(start.text.toString(), found[which].name))
                                start.error = null
                            }
                            .setNegativeButton(R.string.action_cancel, null)
                            .show()
                    }
                }
            }
        }

        dialog.setOnShowListener {
            dialog.getButton(AlertDialog.BUTTON_POSITIVE).setOnClickListener {
                val proto = protos[protoSpinner.selectedItemPosition]
                val id = existing?.id ?: PlaceStore.nextId(this@PaneActivity)
                val parsed = NetPlaces.parseNewPlace(
                    label.text.toString(),
                    address.text.toString(),
                    start.text.toString(),
                    id,
                    proto,
                    domain.text.toString(),
                )
                val place = parsed.getOrElse { e ->
                    // The parse says which field is wrong, so the owner is not
                    // left guessing (an SFTP `\` names the address, not the path).
                    val target = when ((e as? PlaceError)?.field) {
                        PlaceField.NAME -> label
                        PlaceField.DOMAIN -> domain
                        PlaceField.PATH -> start
                        else -> address
                    }
                    target.error = e.message ?: getString(R.string.error_generic)
                    return@setOnClickListener
                }
                try {
                    PlaceStore.save(this@PaneActivity, place)
                } catch (e: IllegalArgumentException) {
                    // A field the store cannot hold (Task 1's `save` requires it):
                    // keep the dialog open instead of crashing the browser.
                    address.error = e.message ?: getString(R.string.error_generic)
                    return@setOnClickListener
                }
                // By id only, through its own store: never into a place or a log.
                password.text?.toString()?.takeIf { it.isNotEmpty() }?.let {
                    PlaceStore.setSecret(this@PaneActivity, place.id, it)
                }
                NetSession.load(this@PaneActivity)
                NetSession.warmPlace(place)
                paneA.reloadSources()
                paneB.reloadSources()
                toast(
                    getString(
                        if (existing == null) R.string.net_place_added else R.string.net_place_saved,
                        place.label,
                    )
                )
                dialog.dismiss()
            }
        }
        dialog.show()
    }

    /** A place's address as the dialog edits it: `user@host:port`, no domain. */
    private fun authorityText(place: Place): String =
        if (place.isImmich) "http://" + place.hosts.first() + ":" + place.port
        else place.user + "@" + place.hosts.first() + ":" + place.port

    /**
     * A place row's long press: edit its authority or remove it.  Only a place
     * the owner added has this menu (comrade is the app's own root) and a picker
     * never edits one.
     */
    override fun onPlaceLongPress(place: Place) {
        if (isPicker()) return
        val items = arrayOf(getString(R.string.net_place_edit), getString(R.string.net_place_remove))
        AlertDialog.Builder(this)
            .setTitle(place.label)
            .setItems(items) { _, which ->
                if (which == 0) showPlaceDialog(place) else confirmRemovePlace(place)
            }
            .show()
    }

    /** Removing a place deletes its password with it, so it always asks first. */
    private fun confirmRemovePlace(place: Place) {
        dangerConfirm(
            R.string.net_place_remove,
            getString(R.string.net_place_remove_message, place.label),
            R.string.net_place_remove,
        ) { removePlace(place) }
    }

    /**
     * Remove a place from the store and from **both** native tables, then rebuild
     * the roots list.  [PlaceStore.remove] forgets the secret first, and
     * [NetSession.forget] clears the pane's table and the provider's, so a
     * document another app already holds for the place cannot go on reading it.
     */
    private fun removePlace(place: Place) {
        PlaceStore.remove(this, place.id)
        NetSession.forget(place.id)
        NetSession.load(this)
        forgetPlaceSettings(place.id)
        paneA.reloadSources()
        paneB.reloadSources()
        toast(getString(R.string.net_place_removed, place.label))
    }

    /**
     * What else a removed place leaves keyed by its id: its root-row line
     * (order + hidden), its per-folder sorts and its Recent entries.  Ids are
     * never reused ([PlaceStore.nextId]), so this is tidiness, not the guard;
     * favourites of the place stay on purpose (shown dimmed, as before).
     */
    private fun forgetPlaceSettings(id: Int) {
        val order = prefs.rootRowOrder
        val newOrder = dev.blazer.files.logic.SettingsRules.forgetPlace(order, id)
        if (newOrder != order) prefs.rootRowOrder = newOrder
        val sorts = dev.blazer.files.logic.FolderSorts.decode(prefs.folderSorts)
        val keptSorts = dev.blazer.files.logic.FolderSorts.dropPlace(sorts, id)
        if (keptSorts.size != sorts.size) prefs.folderSorts = dev.blazer.files.logic.FolderSorts.encode(keptSorts)
        val live = NetSession.places.map { it.id }.toSet()
        val recent = SavedLocations.decodeList(prefs.recentLocations)
        val keptRecent = SavedLocations.dropRemovedPlaces(recent, live)
        if (keptRecent.size != recent.size) prefs.recentLocations = SavedLocations.encodeList(keptRecent)
    }

    override fun onNetChanged(placeId: Int) {
        // Rows are refreshed by the panes; nothing else to do here.
    }

    // ------------------------------------------------------------------
    // favourites (round 3)

    /**
     * Recent locations (overflow menu): newest first, both panes, a tap opens
     * the folder in the active pane.  Entries of removed places are dropped.
     */
    private fun showRecentDialog() {
        val live = NetSession.places.map { it.id }.toSet()
        val stored = SavedLocations.decodeList(prefs.recentLocations)
        val list = SavedLocations.dropRemovedPlaces(stored, live)
        if (list.size != stored.size) prefs.recentLocations = SavedLocations.encodeList(list)
        if (list.isEmpty()) {
            toast(getString(R.string.recent_empty))
            return
        }
        val pane = activeFragment()
        val labels = list.map { loc ->
            val where = pane.describeSaved(loc)
            android.text.SpannableStringBuilder(pane.titleOfSaved(loc)).append('\n').append(
                where,
                android.text.style.RelativeSizeSpan(0.8f),
                android.text.Spanned.SPAN_EXCLUSIVE_EXCLUSIVE,
            )
        }.toTypedArray<CharSequence>()
        AlertDialog.Builder(this)
            .setTitle(R.string.recent_title)
            .setItems(labels) { _, which ->
                if (!pane.openSaved(list[which])) toast(getString(R.string.favourite_not_here))
            }
            .setNeutralButton(R.string.recent_clear) { _, _ -> prefs.recentLocations = "" }
            .setNegativeButton(R.string.action_cancel, null)
            .show()
    }

    /**
     * "Show in other pane": two panes on screen (like the Pane control, the
     * layout setting becomes "Dual pane"), the other pane opens [folder] and
     * becomes the active one.
     */
    override fun onShowInOtherPane(source: PaneFragment, folder: SavedLocation, reveal: ByteArray?) {
        if (isPicker()) return
        val other = panes().first { it !== source }
        if (!panes.dual) {
            prefs.paneMode = 2
            panes.setDual(true)
        }
        if (!other.openSaved(folder, reveal)) {
            toast(getString(R.string.favourite_not_here))
            return
        }
        onPaneTouched(if (other === paneA) 0 else 1)
    }

    override fun isPaneShown(index: Int): Boolean = !isPicker() && (panes.dual || panes.shownPane == index)

    /**
     * Duplicate (row menu): a copy of [entry] into its own folder, through the
     * normal copy job (progress, errors, conflicts) — the engine names a copy
     * into the same folder `name (1).ext` without asking.  Same gates as Copy
     * + Paste into that folder: never in a picker, not inside an archive or a
     * read-only place, a system folder asks first.
     */
    override fun onDuplicateRequested(source: PaneFragment, entry: SelectionEntry, folder: PaneLocation) {
        if (isPicker()) return
        if (refuseArchiveSources(listOf(entry))) return
        if (refuseImmichSources(source, listOf(entry))) return
        if (folder.isReadOnly) {
            toast(readOnlyText(folder))
            return
        }
        refuseIfHardBlocked(listOf(folder), R.string.action_duplicate) {
            source.jobSourcesAsync(listOf(entry)) { sources ->
                if (sources == null || isFinishing) return@jobSourcesAsync
                val job = Transfers.copy(this, sources, folder.toBridge(), folder.path, false)
                if (job <= 0) toast(Core.lastError()) else showProgress()
            }
        }
    }

    override fun onFavouritesChanged() {
        paneA.reloadFavourites()
        paneB.reloadFavourites()
    }

    /**
     * A favourite's menu: Move up / Move down / Remove; a favourite whose place
     * was removed only offers Remove.  Never in a picker (the pane does not ask).
     */
    override fun onFavouriteLongPress(source: PaneFragment, favourite: SavedLocation, available: Boolean) {
        if (isPicker()) return
        val actions = ArrayList<Pair<String, (List<SavedLocation>) -> List<SavedLocation>>>()
        if (available) {
            actions.add(getString(R.string.favourite_move_up) to { l -> SavedLocations.moveUp(l, favourite) })
            actions.add(getString(R.string.favourite_move_down) to { l -> SavedLocations.moveDown(l, favourite) })
        }
        actions.add(getString(R.string.favourite_remove) to { l -> SavedLocations.remove(l, favourite) })
        AlertDialog.Builder(this)
            .setTitle(source.titleOfSaved(favourite))
            .setItems(actions.map { it.first }.toTypedArray()) { _, which ->
                val now = SavedLocations.decodeList(prefs.favourites)
                prefs.favourites = SavedLocations.encodeList(actions[which].second(now))
                onFavouritesChanged()
            }
            .show()
    }

    /**
     * A host key needs a decision.  An unknown key can be accepted once; a
     * CHANGED key is a blocking warning and only "Replace" proceeds, with the
     * old key removed from known_hosts by fs-net.
     */
    override fun onHostKey(place: Place, offer: NetStates.Offer) {
        if (isFinishing || hostKeyDialog?.isShowing == true) return
        val key = "${place.id}|${offer.fingerprint}"
        if (hostKeyShownFor == key) return
        hostKeyShownFor = key
        val changed = offer.changed || offer.revoked
        val host = place.host(NetSession.hostIndex(place))
        val dialog = AlertDialog.Builder(this)
            .setTitle(R.string.net_host_key_title)
            .setMessage(NetStates.hostKeyText(offer, place.label, host))
            .setPositiveButton(
                if (changed) R.string.net_host_key_replace else R.string.net_host_key_accept
            ) { _, _ ->
                val done: (Boolean, String) -> Unit = { ok, message ->
                    if (ok) {
                        toast(getString(R.string.net_connecting))
                        paneA.refresh()
                        paneB.refresh()
                    } else {
                        toast(getString(R.string.net_host_key_failed, message))
                    }
                }
                if (changed) NetSession.replace(place, offer.fingerprint, done)
                else NetSession.accept(place, offer.fingerprint, done)
            }
            .setNegativeButton(R.string.net_host_key_cancel) { _, _ ->
                NetSession.reportFailure(
                    place,
                    NetStates.CODE_HOST_KEY_UNKNOWN,
                    "host key not confirmed",
                )
            }
            .create()
        dialog.setOnShowListener {
            if (changed) {
                dialog.getButton(AlertDialog.BUTTON_POSITIVE)
                    .setTextColor(themeColor(R.attr.blazerDanger))
            }
        }
        dialog.setOnDismissListener {
            if (hostKeyDialog === dialog) {
                hostKeyDialog = null
                hostKeyShownFor = null
            }
        }
        hostKeyDialog = dialog
        dialog.show()
    }

    private fun togglePaneLayout() {
        prefs.paneMode = (prefs.paneMode + 1) % 3
        toast(SettingsOptions.paneModeLabels(this)[prefs.paneMode])
        recreate()
    }

    /**
     * The Properties / Info card: one line per value — a tap copies the value
     * (toast) — then, for a file, checksums on demand (BLAKE3 / SHA-256 through
     * the file's own backend, progress, cancelled when the card closes) and,
     * for a local image, the EXIF basics (GPS coordinates only after a tap).
     */
    private fun showProperties(source: PaneFragment, target: SelectionEntry) {
        val box = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(dp(24), dp(12), dp(24), dp(4))
        }
        val facts = LinearLayout(this).apply { orientation = LinearLayout.VERTICAL }
        box.addView(facts)
        facts.addView(propLine(getString(R.string.props_computing)))
        val scroll = android.widget.ScrollView(this).apply { addView(box) }
        val dialog = AlertDialog.Builder(this)
            .setTitle(R.string.props_title)
            .setView(scroll)
            .setPositiveButton(R.string.action_ok, null)
            .create()
        val checksum = ChecksumRun(dialog)
        checksumRuns.add(checksum)
        dialog.setOnDismissListener {
            checksum.stop()
            checksumRuns.remove(checksum)
        }
        dialog.show()

        fun rows(record: PropertiesRecord): List<Pair<String, String>> {
            val out = ArrayList<Pair<String, String>>()
            out.add(getString(R.string.props_name) to record.name)
            out.add(getString(R.string.props_path) to target.displayPath)
            out.add(getString(R.string.props_type) to Format.typeLabel(record.entry.effectiveKind))
            if (record.isDir) {
                if (record.isRecursive) {
                    out.add(getString(R.string.props_contains) to "${record.files} files, ${record.dirs} folders")
                    out.add(
                        getString(R.string.props_recursive_size) to
                            "${Format.size(record.apparent)} (${Format.size(record.allocated)} on disk)"
                    )
                }
            } else {
                out.add(getString(R.string.props_size) to Format.size(record.entry.size))
                record.entry.mtimeNs?.let { out.add(getString(R.string.props_modified) to Format.dateExact(it, seconds = true)) }
                record.entry.btimeNs?.let { out.add(getString(R.string.props_created) to Format.dateExact(it, seconds = true)) }
                record.entry.atimeNs?.let { out.add(getString(R.string.props_accessed) to Format.dateExact(it, seconds = true)) }
            }
            record.entry.mode?.let { out.add(getString(R.string.props_mode) to "${Format.octal(it)} ${Format.mode(it)}") }
            record.entry.uid?.let { uid -> out.add(getString(R.string.props_owner) to "$uid:${record.entry.gid ?: 0}") }
            return out
        }

        source.loadProperties(target, true) { record ->
            if (isFinishing || !dialog.isShowing) return@loadProperties
            facts.removeAllViews()
            if (record == null) {
                facts.addView(propLine(getString(R.string.error_generic)))
                return@loadProperties
            }
            for ((label, value) in rows(record)) facts.addView(propLine(label, value))
            if (record.isDir) return@loadProperties
            source.checksumLocation(target)?.let { loc -> box.addView(checksum.panel(target.kind, loc)) }
            if (target.kind == Core.KIND_LOCAL && PropertyFacts.isExifImage(target.name)) addExif(box, target, dialog)
        }
    }

    /**
     * One line of the card.  With a [value] it copies the value on a tap; with
     * a [secret] the first tap shows it (GPS coordinates) and the next copies it.
     */
    private fun propLine(label: String, value: String? = null, secret: String? = null): TextView {
        val tv = dev.blazer.files.ui.TextFonts.body(TextView(this), dev.blazer.files.logic.TextRoles.Element.DIALOG_TEXT)
        tv.textSize = 14f
        tv.setPadding(0, dp(3), 0, dp(3))
        tv.setTextColor(themeColor(R.attr.blazerText))
        tv.text = if (value == null) label else "$label: $value"
        if (value == null) return tv
        val ripple = android.util.TypedValue()
        theme.resolveAttribute(android.R.attr.selectableItemBackground, ripple, true)
        tv.setBackgroundResource(ripple.resourceId)
        var shown = secret == null
        tv.setOnClickListener {
            if (!shown) {
                shown = true
                tv.text = "$label: $secret"
                return@setOnClickListener
            }
            copyValue(label, secret ?: value, sensitive = secret != null)
        }
        return tv
    }

    private fun copyValue(label: String, value: String, sensitive: Boolean) {
        val cm = getSystemService(android.content.ClipboardManager::class.java) ?: return
        val clip = ClipData.newPlainText(label, value)
        if (sensitive) {
            clip.description.extras = android.os.PersistableBundle().apply {
                putBoolean(ClipDescription.EXTRA_IS_SENSITIVE, true)
            }
        }
        cm.setPrimaryClip(clip)
        toast(getString(R.string.props_copied, label))
    }

    /**
     * EXIF basics of a local image (ExifInterface; read off the main thread).
     * Only a regular file is read: it is opened with O_NOFOLLOW | O_NONBLOCK
     * (a symlink fails, a FIFO cannot block the open) and checked with fstat
     * on that very descriptor before anything reads from it.
     */
    private fun addExif(box: LinearLayout, target: SelectionEntry, dialog: AlertDialog) {
        val path = target.pathBytes.display
        // A name that is not UTF-8 has no java.io path.
        if (!path.toByteArray(Charsets.UTF_8).contentEquals(target.pathBytes.bytes)) return
        val labels = PropertyFacts.Labels(
            getString(R.string.exif_date),
            getString(R.string.exif_camera),
            getString(R.string.exif_dimensions),
            getString(R.string.exif_gps),
            getString(R.string.exif_gps_hidden),
            getString(R.string.exif_gps_none),
        )
        Core.io {
            var fd: java.io.FileDescriptor? = null
            val facts = runCatching {
                val o = android.system.OsConstants.O_RDONLY or android.system.OsConstants.O_NOFOLLOW or
                    android.system.OsConstants.O_NONBLOCK or android.system.OsConstants.O_CLOEXEC
                val opened = android.system.Os.open(path, o, 0)
                fd = opened
                if (!PropertyFacts.isRegularFileMode(android.system.Os.fstat(opened).st_mode)) return@runCatching null
                val exif = android.media.ExifInterface(opened)
                var w = exif.getAttributeInt(android.media.ExifInterface.TAG_IMAGE_WIDTH, 0)
                var h = exif.getAttributeInt(android.media.ExifInterface.TAG_IMAGE_LENGTH, 0)
                if (w <= 0 || h <= 0) {
                    android.system.Os.lseek(opened, 0, android.system.OsConstants.SEEK_SET)
                    val bo = android.graphics.BitmapFactory.Options().apply { inJustDecodeBounds = true }
                    android.graphics.BitmapFactory.decodeFileDescriptor(opened, null, bo)
                    w = bo.outWidth
                    h = bo.outHeight
                }
                PropertyFacts.exifFacts(
                    exif.getAttribute(android.media.ExifInterface.TAG_DATETIME_ORIGINAL)
                        ?: exif.getAttribute(android.media.ExifInterface.TAG_DATETIME),
                    exif.getAttribute(android.media.ExifInterface.TAG_MAKE),
                    exif.getAttribute(android.media.ExifInterface.TAG_MODEL),
                    w,
                    h,
                    FloatArray(2).let { ll ->
                        if (exif.getLatLong(ll)) doubleArrayOf(ll[0].toDouble(), ll[1].toDouble()) else null
                    },
                    labels,
                )
            }.getOrNull()
            fd?.let { runCatching { android.system.Os.close(it) } }
            Core.main {
                if (facts == null || isFinishing || !dialog.isShowing) return@main
                box.addView(sectionTitle(getString(R.string.exif_title)))
                for (f in facts) box.addView(propLine(f.label, f.value, f.secret))
            }
        }
    }

    private fun sectionTitle(text: String): TextView = dev.blazer.files.ui.TextFonts.body(TextView(this), dev.blazer.files.logic.TextRoles.Element.DIALOG_TEXT).apply {
        this.text = text
        textSize = 12f
        setPadding(0, dp(12), 0, dp(2))
        setTextColor(themeColor(R.attr.blazerIcon))
    }

    /**
     * One checksum run of the card (rust-jni `hashing.rs`): at most one at a
     * time, polled every 200 ms, cancelled and freed when the card closes.
     */
    private inner class ChecksumRun(private val dialog: AlertDialog) {
        private var session = 0L
        private var stopped = false
        private lateinit var bar: ProgressBar
        private lateinit var status: TextView
        private lateinit var results: LinearLayout
        private val buttons = ArrayList<Button>()

        private val tick = object : Runnable {
            override fun run() {
                val id = session
                if (id <= 0 || stopped) return
                val st = PropertyFacts.decodeStatus(NativeBridge.nativeChecksumPoll(id))
                if (st == null) {
                    finish(getString(R.string.error_generic))
                    return
                }
                if (st.permille >= 0) {
                    bar.isIndeterminate = false
                    bar.progress = st.permille
                }
                status.text = getString(R.string.props_checksum_progress, Format.size(st.done), Format.size(st.total))
                if (!st.finished) {
                    main.postDelayed(this, 200)
                    return
                }
                when (st.state) {
                    PropertyFacts.STATE_DONE -> {
                        for ((algo, hex) in st.results()) results.addView(propLine(algo, hex))
                        finish(null)
                    }
                    PropertyFacts.STATE_CANCELLED -> finish(getString(R.string.transfer_cancelled))
                    else -> finish(st.text.ifEmpty { getString(R.string.error_generic) })
                }
            }
        }

        fun panel(kind: Int, location: ByteArray): View {
            val box = LinearLayout(this@PaneActivity).apply { orientation = LinearLayout.VERTICAL }
            box.addView(sectionTitle(getString(R.string.props_checksum)))
            val row = LinearLayout(this@PaneActivity).apply { orientation = LinearLayout.HORIZONTAL }
            for ((label, algo) in listOf(
                "BLAKE3" to PropertyFacts.ALGO_BLAKE3,
                "SHA-256" to PropertyFacts.ALGO_SHA256,
            )) {
                val b = Button(this@PaneActivity, null, android.R.attr.borderlessButtonStyle).apply {
                    text = label
                    isAllCaps = false
                    setTextColor(themeColor(R.attr.blazerIcon))
                    setOnClickListener { start(kind, location, algo) }
                }
                buttons.add(b)
                row.addView(b)
            }
            box.addView(row)
            bar = ProgressBar(this@PaneActivity, null, android.R.attr.progressBarStyleHorizontal).apply {
                max = 1000
                isIndeterminate = true
                visibility = View.GONE
            }
            box.addView(bar)
            status = TextView(this@PaneActivity).apply {
                textSize = 12f
                setTextColor(themeColor(R.attr.blazerTextSecondary))
                visibility = View.GONE
            }
            box.addView(status)
            results = LinearLayout(this@PaneActivity).apply { orientation = LinearLayout.VERTICAL }
            box.addView(results)
            return box
        }

        private fun start(kind: Int, location: ByteArray, algo: Int) {
            if (session != 0L || stopped) return
            session = -1 // starting
            for (b in buttons) b.isEnabled = false
            bar.visibility = View.VISIBLE
            bar.isIndeterminate = true
            status.visibility = View.VISIBLE
            status.text = getString(R.string.props_computing)
            val app = applicationContext
            Core.at(kind) {
                // The root daemon and a place must be set up before a read
                // (the listing path does the same).
                if (kind == Core.KIND_ROOT) RootSupport.configure(app)
                if (kind == Core.KIND_NET) NetSession.configure()
                val id = NativeBridge.nativeChecksumStart(Core.ctx, location, algo)
                val error = if (id <= 0) Core.lastError() else null
                Core.main {
                    if (stopped || isFinishing || !dialog.isShowing) {
                        if (id > 0) Core.io { NativeBridge.nativeChecksumFree(id) }
                        return@main
                    }
                    if (id <= 0) {
                        session = 0
                        finish(error ?: getString(R.string.error_generic))
                        return@main
                    }
                    session = id
                    main.post(tick)
                }
            }
        }

        private fun finish(error: String?) {
            val id = session
            session = 0
            if (id > 0) NativeBridge.nativeChecksumFree(id)
            main.removeCallbacks(tick)
            bar.visibility = View.GONE
            if (error == null) status.visibility = View.GONE else status.text = error
            for (b in buttons) b.isEnabled = true
        }

        /** The card closed: cancel the reader and forget the session. */
        fun stop() {
            stopped = true
            main.removeCallbacks(tick)
            val id = session
            session = 0
            if (id > 0) Core.io { NativeBridge.nativeChecksumFree(id) }
        }
    }

    // ------------------------------------------------------------------
    // progress

    private fun showProgress() {
        if (progressDialog?.isShowing == true) return
        val view = LayoutInflater.from(this).inflate(R.layout.dialog_transfer, null)
        progressViews = view
        val dialog = AlertDialog.Builder(this)
            .setTitle(R.string.transfer_copying)
            .setView(view)
            .setPositiveButton(R.string.action_background, null)
            .setNeutralButton(R.string.action_pause, null)
            .setNegativeButton(R.string.action_cancel, null)
            .create()
        dialog.setOnShowListener {
            dialog.getButton(AlertDialog.BUTTON_POSITIVE).setOnClickListener { dialog.dismiss() }
            buttonIcon(
                dialog.getButton(AlertDialog.BUTTON_NEGATIVE),
                IconTable.drawableForAction(IconTable.Action.CANCEL),
                IconTable.TEAL,
            )
            buttonIcon(
                dialog.getButton(AlertDialog.BUTTON_NEUTRAL),
                IconTable.drawableForAction(IconTable.Action.PAUSE),
                IconTable.TEAL,
            )
            dialog.getButton(AlertDialog.BUTTON_NEUTRAL).setOnClickListener {
                val job = Transfers.find(progressJob)
                if (job != null) {
                    if (job.isPaused) Transfers.resume(job.id) else Transfers.pause(job.id)
                }
            }
            dialog.getButton(AlertDialog.BUTTON_NEGATIVE).setOnClickListener {
                Transfers.find(progressJob)?.let { Transfers.cancel(it.id) }
            }
        }
        dialog.setOnDismissListener {
            progressDialog = null
            progressViews = null
        }
        progressDialog = dialog
        dialog.show()
        updateProgress()
    }

    private fun updateProgress() {
        val view = progressViews ?: return
        val dialog = progressDialog ?: return
        if (!dialog.isShowing) return
        val jobs = Transfers.activeJobs()
        if (jobs.isEmpty()) {
            dialog.dismiss()
            return
        }
        val job = jobs.first()
        progressJob = job.id
        dialog.setTitle(
            when (job.state) {
                JobSnapshot.STATE_SCANNING -> getString(R.string.transfer_scanning)
                else -> job.title()
            }
        )
        val file = view.findViewById<TextView>(R.id.tv_file)
        val counts = view.findViewById<TextView>(R.id.tv_counts)
        val speed = view.findViewById<TextView>(R.id.tv_speed)
        val dest = view.findViewById<TextView>(R.id.tv_dest)
        val bar = view.findViewById<ProgressBar>(R.id.bar_total)

        file.text = job.name.ifEmpty { job.title() }
        counts.text = getString(R.string.transfer_files, job.filesDone.toString(), job.filesTotal.toString()) +
            if (job.filesTotal == 0L) "  ·  " + Format.size(job.bytesDone) else ""
        val eta = Format.eta(job.bytesTotal - job.bytesDone, job.rate)
        speed.text = buildString {
            if (job.rate > 0) append(getString(R.string.transfer_speed, Format.size(job.rate)))
            if (eta != null) {
                if (isNotEmpty()) append("   ")
                append(getString(R.string.transfer_eta, eta))
            }
        }
        dest.text = job.destination?.let { getString(R.string.transfer_destination, Core.displayPath(it.display)) }
            .orEmpty()
        if (job.bytesTotal > 0) {
            bar.isIndeterminate = false
            bar.progress = ((job.bytesDone * 1000) / job.bytesTotal).toInt()
        } else {
            bar.isIndeterminate = true
        }
        dialog.getButton(AlertDialog.BUTTON_NEUTRAL).text =
            if (job.isPaused) getString(R.string.action_resume) else getString(R.string.action_pause)
        buttonIcon(
            dialog.getButton(AlertDialog.BUTTON_NEUTRAL),
            IconTable.drawableForAction(
                if (job.isPaused) IconTable.Action.RESUME else IconTable.Action.PAUSE
            ),
            IconTable.TEAL,
        )
    }

    /** A small tinted icon in a dialog button (the Daemon set, tinted at runtime). */
    private fun buttonIcon(button: Button, drawableRes: Int, tint: Int) {
        val d = androidx.core.content.ContextCompat.getDrawable(this, drawableRes)?.mutate()
        d?.setTint(tint)
        button.setCompoundDrawablesRelativeWithIntrinsicBounds(d, null, null, null)
        button.compoundDrawablePadding = dp(6)
    }

    // ------------------------------------------------------------------
    // questions

    override fun onJobsChanged() {
        for (job in Transfers.allJobs()) {
            if (job.state == JobSnapshot.STATE_DONE ||
                job.state == JobSnapshot.STATE_FAILED ||
                job.state == JobSnapshot.STATE_CANCELLED
            ) {
                if (FileClipboard.onJobFinished(job.id, job.state)) updatePasteVisibility()
                if (job.state == JobSnapshot.STATE_FAILED &&
                    job.lastErrorCode == PaneFragment.ERR_PASSWORD_REQUIRED &&
                    job.retryWithPassword != null
                ) {
                    offerPasswordRetry(job)
                }
            }
        }
        updateProgress()
        checkNameJobs()
        if (resumed) showNextQuestion()
    }

    override fun onAllDone() {
        val last = Transfers.allJobs().lastOrNull()
        if (last != null) {
            when (last.state) {
                // B6 / R19-7 / R19-9: a job can finish with items it left
                // out; the core hands their texts back as the "error" text.
                JobSnapshot.STATE_DONE -> {
                    val problems = last.errorText
                    if (offerRetry(last)) {
                        // The dialog says what was left out and offers the retry.
                    } else if (problems == null || isFinishing) {
                        toast(getString(R.string.transfer_finished))
                    } else {
                        AlertDialog.Builder(this)
                            .setMessage(getString(R.string.transfer_finished_with_problems, problems))
                            .setPositiveButton(android.R.string.ok, null)
                            .show()
                    }
                }
                JobSnapshot.STATE_CANCELLED -> toast(getString(R.string.transfer_cancelled))
                JobSnapshot.STATE_FAILED -> if (!offerRetry(last)) {
                    toast(last.errorText ?: getString(R.string.transfer_failed))
                }
            }
        }
        paneA.refresh()
        paneB.refresh()
        checkNameJobs()
    }

    /**
     * A copy/move that failed or skipped failed items: list what did not
     * complete and offer "Retry these" — one job that redoes exactly those
     * items, each to the destination the first run used, with the first
     * run's "apply to all" answers ([RetryRules.plan] on the core's per-item
     * outcomes).  Only what cannot be known (a child list cut at the core's
     * cap, a forgotten job) is listed "not retried … by hand".  True when a
     * dialog was shown.
     */
    private fun offerRetry(job: Transfers.Job): Boolean {
        val spec = job.retry ?: return false
        if (isFinishing || !RetryRules.worthOffering(job.state, job.errors)) return false
        job.retry = null
        val finished = job.state == JobSnapshot.STATE_DONE
        val head = if (finished) {
            job.errorText ?: resources.getQuantityString(R.plurals.retry_errors, job.errors.toInt(), job.errors.toInt())
        } else {
            job.errorText ?: getString(R.string.transfer_failed)
        }
        val plan = when (val outcome = RetryRules.plan(spec, job.outcomes)) {
            is RetryRules.Outcome.CannotTell -> {
                AlertDialog.Builder(this)
                    .setTitle(job.title())
                    .setMessage(head + "\n\n" + getString(R.string.retry_unknown_job))
                    .setPositiveButton(android.R.string.ok, null)
                    .show()
                return true
            }
            is RetryRules.Outcome.Plan -> outcome
        }
        if (plan.isEmpty) return false
        val byHand = if (spec.move) R.string.retry_by_hand_move else R.string.retry_by_hand_copy
        fun StringBuilder.bullets(labels: List<String>, text: (String) -> String) {
            for (l in labels.take(RETRY_LIST_MAX)) append("• ").append(text(l)).append('\n')
            if (labels.size > RETRY_LIST_MAX) append("… +").append(labels.size - RETRY_LIST_MAX).append('\n')
        }
        val message = buildString {
            append(head).append("\n\n")
            if (plan.retry.isNotEmpty()) {
                append(resources.getQuantityString(R.plurals.retry_not_completed, plan.retry.size, plan.retry.size)).append('\n')
                bullets(plan.retry.map { it.label }) { it }
                append(getString(R.string.retry_to, spec.targetPath.display)).append("\n\n")
            }
            if (plan.byHand.isNotEmpty()) {
                bullets(plan.byHand) { getString(byHand, it) }
                append('\n')
            }
            if (plan.gone.isNotEmpty()) {
                bullets(plan.gone) { getString(R.string.retry_gone, it) }
                append('\n')
            }
            if (plan.loops.isNotEmpty()) {
                bullets(plan.loops) { getString(R.string.retry_loop, it) }
                append('\n')
            }
            if (plan.copiedSourceKept.isNotEmpty()) {
                bullets(plan.copiedSourceKept) { getString(R.string.retry_copied_source_kept, it) }
                append('\n')
            }
            if (plan.yourSkips > 0) {
                append(resources.getQuantityString(R.plurals.retry_your_skips, plan.yourSkips, plan.yourSkips))
            }
        }.trimEnd()
        val dialog = AlertDialog.Builder(this)
            .setTitle(job.title())
            .setMessage(message)
        if (plan.retry.isNotEmpty()) {
            dialog.setPositiveButton(R.string.retry_these) { _, _ -> retryUnfinished(spec, plan) }
                .setNegativeButton(R.string.action_cancel, null)
        } else {
            dialog.setPositiveButton(android.R.string.ok, null)
        }
        dialog.show()
        return true
    }

    /**
     * Submits [plan]'s items as one copy/move into [spec]'s destination: each
     * item to its recorded destination, started with the first run's policy
     * (minus what may never answer inside a folder), and for a move the
     * source folders to remove afterwards if empty ([RetryRules.Outcome.Plan.prune]).
     */
    private fun retryUnfinished(spec: RetryRules.Spec, plan: RetryRules.Outcome.Plan) {
        if (isFinishing) return
        // The same gate a first submit passes (review 4, nit 5d).
        transferGate(spec.move, RetryRules.gateSources(plan), RetryRules.gateDestination(spec)) { submitRetry(spec, plan) }
    }

    private fun submitRetry(spec: RetryRules.Spec, plan: RetryRules.Outcome.Plan) {
        if (isFinishing) return
        val items = plan.retry
        val sources = items.map { it.source }
        val job = Transfers.copyExact(
            this, sources, items.map { it.target }, items.map { it.replace }, plan.policy,
            spec.target, spec.targetPath, spec.move, plan.prune,
        )
        if (job <= 0) {
            toast(Core.lastError())
            return
        }
        Transfers.noteArchive(job, sources.firstOrNull { isArchiveLocation(it) })
        Transfers.noteRetry(
            job,
            RetryRules.Spec(spec.move, sources, items.map { it.isDir }, spec.target, spec.targetPath, spec.clipGeneration),
        )
        // A retried cut that completes must clear the cut like the paste would have.
        val gen = spec.clipGeneration
        if (spec.move && gen != null && FileClipboard.snapshot()?.generation == gen && !FileClipboard.hasPendingPaste()) {
            FileClipboard.markPasteSubmitted(job, gen)
        }
        updatePasteVisibility()
        showProgress()
    }

    override fun onQuestion(job: Transfers.Job, question: QuestionRecord) {
        if (resumed) showNextQuestion()
    }

    /**
     * Shows the first pending question, if any.  Questions are re-fetched state
     * (review R1): a question raised while this screen was stopped is shown as
     * soon as it resumes.
     */
    private fun showNextQuestion() {
        if (!resumed || questionDialog != null) return
        val pending = Transfers.pendingQuestions().firstOrNull() ?: return
        val job = Transfers.find(pending.jobId) ?: return
        askQuestion(job, pending.question)
    }

    private fun askQuestion(job: Transfers.Job, q: QuestionRecord) {
        if (isFinishing) return
        val options = Answers.offered(q)
        if (options.isEmpty()) {
            // Always end in an answer: if nothing is offered, cancel.
            Transfers.answer(job.id, q.questionId, Answers.dismissBit(q), false)
            return
        }
        var answered = false
        fun send(bit: Int, all: Boolean, rename: String?) {
            if (answered) return
            answered = true
            val rc = Transfers.answer(job.id, q.questionId, bit, all, rename)
            if (rc != 0) {
                // The core refused (stale id or a mask we mis-read).  Re-show
                // with the fresh question instead of parking the job.
                main.postDelayed({ showNextQuestion() }, 800)
            }
        }

        val box = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(dp(24), dp(16), dp(24), dp(4))
        }
        box.addView(dev.blazer.files.ui.TextFonts.body(TextView(this), dev.blazer.files.logic.TextRoles.Element.DIALOG_TEXT).apply {
            text = questionText(q)
            textSize = 14f
        })
        val applyAll = CheckBox(this).apply {
            text = Answers.APPLY_ALL
            visibility = if (Answers.supportsApplyAll(q)) View.VISIBLE else View.GONE
        }
        box.addView(applyAll)
        // An entry of an encrypted archive: ask for the password right here,
        // hand it to the open archive and retry the same entry.
        val archiveLoc = job.archiveLocation
        if (q.errorCode == PaneFragment.ERR_PASSWORD_REQUIRED && archiveLoc != null &&
            q.allows(QuestionRecord.A_RETRY)
        ) {
            val pwField = passwordField(R.string.archive_password)
            box.addView(pwField)
            box.addView(Button(this).apply {
                text = getString(R.string.archive_password_use)
                setOnClickListener {
                    val pw = pwField.text.toString()
                    if (pw.isEmpty()) {
                        pwField.error = getString(R.string.archive_password)
                        return@setOnClickListener
                    }
                    answered = true
                    questionDialog?.dismiss()
                    Core.io {
                        val rc = dev.blazer.files.NativeBridge.nativeArchivePassword(
                            Core.ctx,
                            archiveLoc,
                            pw.toByteArray(Charsets.UTF_8),
                        )
                        Core.main {
                            if (rc != 0) toast(Core.lastError())
                            Transfers.answer(job.id, q.questionId, QuestionRecord.A_RETRY, false)
                        }
                    }
                }
            })
        }
        var renameField: EditText? = null
        if (options.any { it.bit == QuestionRecord.A_RENAME }) {
            renameField = EditText(this).apply {
                // No suggestion from the core: leave it empty instead of
                // pre-filling the conflicting name, which would just re-ask
                // (review F21).
                setText(q.suggestedName)
                hint = "New name"
                setSingleLine(true)
            }
            box.addView(renameField)
        }

        lateinit var dialog: AlertDialog
        for (option in options) {
            box.addView(Button(this).apply {
                text = option.label
                setOnClickListener {
                    if (option.bit == QuestionRecord.A_RENAME) {
                        val typed = renameField?.text?.toString()?.trim()
                        if (typed.isNullOrEmpty()) {
                            renameField?.error = "Enter a name"
                            return@setOnClickListener
                        }
                        send(option.bit, false, typed)
                    } else {
                        send(option.bit, applyAll.isChecked && option.supportsApplyAll, null)
                    }
                    dialog.dismiss()
                }
            })
        }

        dialog = AlertDialog.Builder(this)
            .setTitle(Answers.titleFor(q, job.kind))
            .setView(box)
            .setOnCancelListener {
                // Back or an outside tap must still close the question.
                send(Answers.dismissBit(q), false, null)
            }
            .create()
        dialog.setOnDismissListener {
            if (!answered) send(Answers.dismissBit(q), false, null)
            questionDialog = null
            main.post { showNextQuestion() }
        }
        questionDialog = dialog
        dialog.show()
    }

    private fun questionText(q: QuestionRecord): String = when (q.kind) {
        QuestionRecord.Q_CONFLICT -> buildString {
            append(getString(R.string.transfer_question_conflict, q.dstName.ifEmpty { q.srcName }))
            if (q.hasDst) {
                append("\n\n")
                append(
                    dev.blazer.files.logic.DisplayFormats.conflictSides(
                        q.dstSize,
                        q.dstMtimeNs?.let { it / 1_000_000 },
                        q.srcSize,
                        q.srcMtimeNs?.let { it / 1_000_000 },
                        size = { Format.size(it) },
                        date = { Format.dateExact(it * 1_000_000, seconds = true) },
                    )
                )
            }
        }
        QuestionRecord.Q_INTO_ITSELF ->
            "“${q.srcName}” is inside “${q.dstName}” — it cannot be copied or moved into itself."
        QuestionRecord.Q_OVER_ITSELF ->
            "“${q.srcName}” is the same item as the target."
        QuestionRecord.Q_ERROR -> q.errorMessage.ifEmpty { q.srcName }
        else -> q.errorMessage.ifEmpty { q.srcName }
    }

    private fun dp(value: Int): Int = (value * resources.displayMetrics.density).toInt()

    // ------------------------------------------------------------------

    protected fun setPickerSummary(text: String) {
        pickerSummary.text = text
    }

    protected fun setPickerConfirmLabel(label: String) {
        pickerConfirm.text = label
    }

    protected fun setPickerConfirmEnabled(enabled: Boolean) {
        pickerConfirm.isEnabled = enabled
    }

    protected fun toast(text: String) {
        if (isFinishing) return
        Toast.makeText(this, text, Toast.LENGTH_SHORT).show()
    }

    companion object {
        private const val TAG_A = "paneA"
        private const val TAG_B = "paneB"
        private const val REQ_NOTIFICATIONS = 41
        private const val RETRY_LIST_MAX = 12
    }
}
