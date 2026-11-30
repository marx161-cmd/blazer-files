import dev.blazer.files.logic.JobSources;
import dev.blazer.files.logic.PathBytes;
import dev.blazer.files.logic.Selection;
import dev.blazer.files.logic.TreeBuilder;
import dev.blazer.files.ui.Row;
import dev.blazer.files.wire.JobSnapshot;
import dev.blazer.files.wire.ListingModel;

import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.nio.file.Paths;
import java.util.*;

/**
 * D1/C1 re-check against the CURRENT classes: a flattened tree with an
 * expanded sub-folder is built by the app's TreeBuilder from real listings;
 * rows are ticked exactly as PaneFragment.toggleSelection does; sources come
 * from JobSources.build; the job is submitted with the same arguments as
 * Transfers.delete / Transfers.copy / Transfers.rename.
 */
public class P5_DeleteMoveChain {
    public static void main(String[] args) throws Exception {
        Path base = Paths.get(args[0]).toAbsolutePath();
        Path docs = base.resolve("Documents");
        Path photos = docs.resolve("photos");
        Path dest = base.resolve("Dest");
        Files.createDirectories(photos);
        Files.createDirectories(dest);
        Files.writeString(docs.resolve("victim.txt"), "delete me");
        Files.writeString(docs.resolve("important.doc"), "keep");
        Files.writeString(photos.resolve("holiday.jpg"), "delete me too");
        Files.writeString(photos.resolve("other.jpg"), "move me");

        long ctx = Fx.NB.nativeContextNew(2);
        PathBytes docsP = Fx.pb(docs.toString());
        PathBytes photosP = Fx.pb(photos.toString());
        Map<PathBytes, ListingModel> dirs = new HashMap<>();
        dirs.put(docsP, Fx.list(ctx, docsP, false).model);
        dirs.put(photosP, Fx.list(ctx, photosP, false).model);
        Set<PathBytes> expanded = new LinkedHashSet<>(List.of(docsP, photosP));

        TreeBuilder.Result res = TreeBuilder.INSTANCE.build(docsP, expanded, TreeBuilder.MAX_ROWS, dirs::get);
        System.out.println("rows built: " + res.getRows().size() + " (expected 5), truncated=" + res.getTruncated());
        Row victim = null, holiday = null, other = null, important = null;
        for (Row r : res.getRows()) {
            System.out.printf("  depth=%d name=%-14s path=%s%n", r.getDepth(), r.name(), r.getPathBytes().getDisplay());
            switch (r.name()) {
                case "victim.txt": victim = r; break;
                case "holiday.jpg": holiday = r; break;
                case "other.jpg": other = r; break;
                case "important.doc": important = r; break;
            }
        }
        boolean ok = res.getRows().size() == 5;

        // 1. delete one top-level file + one file from the expanded sub-folder
        Selection sel = new Selection();
        sel.toggle(Fx.entryOf(victim));
        sel.toggle(Fx.entryOf(holiday));
        List<byte[]> src = JobSources.INSTANCE.build(sel.getAll());
        for (byte[] s : src) System.out.println("delete source: " + Fx.hex(Arrays.copyOfRange(s, 1, s.length)));
        JobSnapshot d = Fx.waitFinished(ctx, Fx.submitDelete(ctx, src), 10_000);
        boolean delOk = d.getState() == JobSnapshot.STATE_DONE
                && !Files.exists(docs.resolve("victim.txt")) && !Files.exists(photos.resolve("holiday.jpg"))
                && Files.exists(docs.resolve("important.doc")) && Files.exists(photos.resolve("other.jpg"))
                && Files.isDirectory(photos);
        System.out.println("delete: state=" + d.getState() + " exactly the two ticked files gone, rest kept: " + delOk);

        // 2. move a file of the expanded sub-folder into Dest
        sel.clear();
        sel.toggle(Fx.entryOf(other));
        JobSnapshot m = Fx.waitFinished(ctx, Fx.submitCopy(ctx, JobSources.INSTANCE.build(sel.getAll()), Fx.pb(dest.toString()), true), 10_000);
        boolean mvOk = m.getState() == JobSnapshot.STATE_DONE && Files.exists(dest.resolve("other.jpg"))
                && !Files.exists(photos.resolve("other.jpg")) && Files.isDirectory(photos);
        System.out.println("move: state=" + m.getState() + " only other.jpg moved, photos/ kept: " + mvOk);

        // 3. rename (PaneActivity.kt:338-348 -> Transfers.rename, Transfers.kt:132-140)
        List<byte[]> rs = JobSources.INSTANCE.build(List.of(Fx.entryOf(important)));
        long rj = Fx.NB.nativeJobSubmit(ctx, JobSnapshot.JOB_RENAME, rs.get(0), new byte[0][],
                "renamed.doc".getBytes(StandardCharsets.UTF_8));
        JobSnapshot r = Fx.waitFinished(ctx, rj, 10_000);
        boolean rnOk = r.getState() == JobSnapshot.STATE_DONE && Files.exists(docs.resolve("renamed.doc"))
                && Files.isDirectory(docs) && Files.exists(base.resolve("Documents"));
        System.out.println("rename: state=" + r.getState() + " file renamed, folder untouched: " + rnOk);

        boolean all = ok && delOk && mvOk && rnOk;
        System.out.println(all ? "RESULT: D1/C1 FIXED - delete/move/rename act on exactly the ticked rows (incl. expanded sub-folder rows)"
                               : "RESULT: D1/C1 NOT FIXED");
        System.exit(all ? 0 : 1);
    }
}
