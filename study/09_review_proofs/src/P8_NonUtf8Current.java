import dev.blazer.files.logic.JobSources;
import dev.blazer.files.logic.PathBytes;
import dev.blazer.files.logic.Selection;
import dev.blazer.files.logic.SelectionEntry;
import dev.blazer.files.ui.Row;
import dev.blazer.files.wire.JobSnapshot;
import dev.blazer.files.wire.ListingModel;

import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.nio.file.Paths;
import java.util.List;

/**
 * D2 / old proof P4, redone against the CURRENT row/selection/job classes.
 *
 * Fixture (made by run.sh with printf, since Java cannot name it):
 *   a\xff.txt         "victim"
 *   a\xef\xbf\xbd.txt "precious"   (the U+FFFD look-alike, valid UTF-8)
 *
 * Part A: delete a\xff.txt through Row -> SelectionEntry -> JobSources ->
 *         nativeJobSubmit(DELETE) exactly as the pane does.
 * Part B: the Rename dialog pre-fills SelectionEntry.name (a lossy String,
 *         PaneActivity.kt:324) and sends newName.toByteArray(UTF_8)
 *         (Transfers.kt:138).  Pressing OK without editing asks the core to
 *         rename a\xff.txt onto the look-alike.
 * Part C: PaneFragment saves currentDir as a display String
 *         (PaneFragment.kt:246) and restores it with PathBytes.of(String)
 *         (:140).  A pane inside a raw-named folder comes back in the
 *         look-alike folder.
 */
public class P8_NonUtf8Current {
    static final byte[] RAW = {'a', (byte) 0xff, '.', 't', 'x', 't'};

    static Row findRaw(PathBytes parent, ListingModel m) {
        for (Row r : Fx.rowsOf(parent, m)) {
            if ((m.entryFlags(r.getEntryIndex()) & ListingModel.ENTRY_NAME_NOT_UTF8) != 0) return r;
        }
        return null;
    }

    public static void main(String[] args) throws Exception {
        Path base = Paths.get(args[0]).toAbsolutePath();
        Path lookalike = base.resolve("a�.txt");
        long ctx = Fx.NB.nativeContextNew(2);
        PathBytes parent = Fx.pb(base.toString());

        // ---- A
        ListingModel m = Fx.list(ctx, parent, false).model;
        Row raw = findRaw(parent, m);
        System.out.println("A: raw row display name = " + raw.name() + ", rawName = " + Fx.hex(raw.getRawName()));
        Selection sel = new Selection();
        sel.toggle(Fx.entryOf(raw));
        List<byte[]> src = JobSources.INSTANCE.build(sel.getAll());
        System.out.println("A: delete source = " + Fx.hex(src.get(0)));
        JobSnapshot d = Fx.waitFinished(ctx, Fx.submitDelete(ctx, src), 10_000);
        ListingModel after = Fx.list(ctx, parent, false).model;
        boolean aOk = d.getState() == JobSnapshot.STATE_DONE && findRaw(parent, after) == null
                && Files.readString(lookalike).equals("precious");
        System.out.println("A: raw file gone, look-alike still 'precious': " + aOk);

        // ---- B: recreate the raw file through the core (rename job takes raw bytes), then the UI rename path
        Path ph = base.resolve("placeholder.tmp");
        Files.writeString(ph, "victim2");
        long rj = Fx.NB.nativeJobSubmit(ctx, JobSnapshot.JOB_RENAME, Fx.loc(Fx.pb(ph.toString())), new byte[0][], RAW);
        Fx.waitFinished(ctx, rj, 10_000);
        m = Fx.list(ctx, parent, false).model;
        raw = findRaw(parent, m);
        SelectionEntry target = Fx.entryOf(raw);
        String prefilled = target.getName();                  // PaneActivity.kt:324 input.setText(target.name)
        List<byte[]> rs = JobSources.INSTANCE.build(List.of(target));
        long job = Fx.NB.nativeJobSubmit(ctx, JobSnapshot.JOB_RENAME, rs.get(0), new byte[0][],
                prefilled.getBytes(StandardCharsets.UTF_8)); // Transfers.rename
        JobSnapshot r = Fx.waitFinished(ctx, job, 10_000);
        byte[] err = Fx.NB.nativeJobError(ctx, job);
        String precious = Files.readString(lookalike);
        System.out.println("B: rename with the pre-filled text \"" + prefilled + "\" -> state=" + r.getState()
                + " error=" + (err == null ? null : new String(err, StandardCharsets.UTF_8))
                + "; look-alike now contains '" + precious + "'");
        boolean bLoss = !precious.equals("precious");

        // ---- C: saved-state round trip of a raw-named current folder
        byte[] rawDir = {'d', (byte) 0xff};
        PathBytes rawDirP = parent.child(rawDir);
        Fx.waitFinished(ctx, Fx.NB.nativeJobSubmit(ctx, JobSnapshot.JOB_MKDIR, Fx.loc(rawDirP), new byte[0][], null), 10_000);
        Path lookDir = base.resolve("d�");
        Files.createDirectories(lookDir);
        PathBytes restored = PathBytes.Companion.of(rawDirP.getDisplay()); // onSaveInstanceState -> onCreate
        System.out.println("C: currentDir " + Fx.hex(rawDirP.getBytes()) + " restored as " + Fx.hex(restored.getBytes())
                + " equal=" + restored.equals(rawDirP));
        Path payload = base.resolve("payload.txt");
        Files.writeString(payload, "copied");
        JobSnapshot c = Fx.waitFinished(ctx, Fx.submitCopy(ctx,
                List.of(Fx.loc(Fx.pb(payload.toString()))), restored, false), 10_000);
        boolean cWrong = c.getState() == JobSnapshot.STATE_DONE && Files.exists(lookDir.resolve("payload.txt"));
        System.out.println("C: copy into the restored pane's folder landed in the look-alike folder: " + cWrong);

        System.out.println(aOk ? "RESULT A: D2 delete path FIXED (exact bytes reach the job)" : "RESULT A: D2 delete NOT fixed");
        System.out.println(bLoss ? "RESULT B: CONFIRMED - un-edited Rename OVERWROTE the look-alike file"
                                 : "RESULT B: un-edited Rename did not overwrite the look-alike (core refused or kept it)");
        System.out.println(cWrong ? "RESULT C: CONFIRMED - restored pane points at the look-alike folder"
                                  : "RESULT C: not reproduced");
        System.exit(aOk ? 0 : 1);
    }
}
