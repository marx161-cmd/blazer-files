import dev.blazer.files.NativeBridge;
import dev.blazer.files.ui.Row;
import dev.blazer.files.wire.JobSnapshot;
import dev.blazer.files.wire.ListingModel;

import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.nio.file.Paths;
import java.util.ArrayList;
import java.util.HashMap;
import java.util.HashSet;
import java.util.List;
import java.util.Map;
import java.util.Set;

/**
 * Finding F1: Row.ofEntry() stores the PARENT directory as row.path.
 *
 * Uses the app's own compiled Row / ListingModel classes and the real JNI
 * bridge (host .so).  Three parts:
 *  A. every file row of a listing reports path == the listed directory;
 *  B. PaneFragment.appendNode() (replicated verbatim) recurses into the same
 *     node for every directory entry -> exponential row count (ANR/OOM);
 *  C. "select victim.txt, Delete" = Transfers.delete([row.path]) submits a
 *     JOB_DELETE for the whole directory, which the core then deletes.
 */
public class P1_RowPathIsParent {

    static byte[] loc(String path) {           // == Core.local(path)
        byte[] p = path.getBytes(StandardCharsets.UTF_8);
        byte[] out = new byte[p.length + 1];
        System.arraycopy(p, 0, out, 1, p.length);
        return out;
    }

    static final NativeBridge NB = NativeBridge.INSTANCE;

    public static void main(String[] args) throws Exception {
        Path base = Paths.get(args[0]);
        Path dir = base.resolve("Documents");
        for (String d : new String[]{"photos", "music", "notes"}) Files.createDirectories(dir.resolve(d));
        Files.writeString(dir.resolve("victim.txt"), "delete only me");
        Files.writeString(dir.resolve("important.doc"), "keep me");
        Files.writeString(dir.resolve("photos/holiday.jpg"), "keep me too");

        long ctx = NB.nativeContextNew(2);
        long id = NB.nativeList(ctx, loc(dir.toString()), 0, false, false);
        ListingModel model = new ListingModel(NB.nativeListBytes(ctx, id));

        // --- A ---------------------------------------------------------------
        System.out.println("A. rows built exactly as PaneFragment.appendNode does (Row.ofEntry(depth, node.path, model, entry)):");
        Row victim = null;
        for (int pos = 0; pos < model.getPositions(); pos++) {
            int e = model.entryIndexAt(pos);
            Row r = Row.Companion.ofEntry(1, dir.toString(), model, e);
            System.out.printf("   name=%-14s isDir=%-5s row.path=%s%n", r.name(), r.isDir(), r.getPath());
            if (r.name().equals("victim.txt")) victim = r;
        }
        boolean allParent = true;
        for (int pos = 0; pos < model.getPositions(); pos++) {
            Row r = Row.Companion.ofEntry(1, dir.toString(), model, model.entryIndexAt(pos));
            allParent &= r.getPath().equals(dir.toString());
        }
        System.out.println("   => every row.path equals the listed directory: " + allParent);

        // --- B ---------------------------------------------------------------
        Map<String, ListingModel> dirs = new HashMap<>();
        dirs.put(dir.toString(), model);
        Set<String> expanded = new HashSet<>();
        expanded.add(dir.toString());                    // the listed dir is expanded (it is shown)
        List<Row> out = new ArrayList<>();
        long cap = 3_000_000;
        boolean capped = false;
        try {
            appendNode(dir.toString(), dirs, expanded, out, 1, cap);
        } catch (IllegalStateException stop) {
            capped = true;
        }
        System.out.println("B. appendNode replica for ONE expanded folder with 3 sub-folders and 2 files:");
        System.out.println("   rows produced = " + out.size() + (capped ? " (stopped at the cap of " + cap + ", the real loop goes to depth 32 = ~5^32 rows)" : ""));

        // --- C ---------------------------------------------------------------
        // toggleSelection(row): selected[row.path] = Selected(row.path, row.name(), row.isDir(), ...)
        // PaneActivity.onDeleteRequested -> Transfers.delete(targets.map { it.path })
        //   -> submit(JOB_DELETE, target = paths.first(), sources = paths)
        String selectedPath = victim.getPath();
        System.out.println("C. user ticks '" + victim.name() + "', dialog says \"Delete 1 item?\" (isDir=" + victim.isDir()
                + "), Transfers.delete gets path: " + selectedPath);
        long job = NB.nativeJobSubmit(ctx, JobSnapshot.JOB_DELETE, loc(selectedPath),
                new byte[][]{loc(selectedPath)}, null);
        long t0 = System.currentTimeMillis();
        int state = -1;
        while (System.currentTimeMillis() - t0 < 20_000) {
            JobSnapshot s = JobSnapshot.Companion.decode(NB.nativeJobSnapshot(ctx, job));
            state = s.getState();
            if (s.isFinished()) break;
            Thread.sleep(10);
        }
        System.out.println("   job state = " + state + " (4 = DONE)");
        System.out.println("   Documents/ still exists?          " + Files.exists(dir));
        System.out.println("   Documents/important.doc exists?   " + Files.exists(dir.resolve("important.doc")));
        System.out.println("   Documents/photos/holiday.jpg?      " + Files.exists(dir.resolve("photos/holiday.jpg")));
        boolean lost = !Files.exists(dir);
        System.out.println(lost ? "RESULT: F1 CONFIRMED - deleting one file deleted its whole folder"
                                : "RESULT: not reproduced");
        System.exit(lost && allParent ? 0 : 1);
    }

    /** Verbatim logic of PaneFragment.appendNode (lines 289-301), with ensureDir omitted. */
    static void appendNode(String nodePath, Map<String, ListingModel> dirs, Set<String> expanded,
                           List<Row> out, int depth, long cap) {
        if (depth > 32) return;
        ListingModel model = dirs.get(nodePath);
        if (model == null) return;
        for (int pos = 0; pos < model.getPositions(); pos++) {
            int entry = model.entryIndexAt(pos);
            Row row = Row.Companion.ofEntry(depth, nodePath, model, entry);
            out.add(row);
            if (out.size() >= cap) throw new IllegalStateException("cap");
            if (row.isDir() && expanded.contains(row.getPath())) {
                if (dirs.get(row.getPath()) != null) appendNode(row.getPath(), dirs, expanded, out, depth + 1, cap);
            }
        }
    }
}
