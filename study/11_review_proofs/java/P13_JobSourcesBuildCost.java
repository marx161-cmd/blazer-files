import dev.blazer.files.NativeBridge;
import dev.blazer.files.logic.JobSources;
import dev.blazer.files.logic.PathBytes;
import dev.blazer.files.logic.Selection;
import dev.blazer.files.logic.SelectionEntry;
import dev.blazer.files.logic.TreeBuilder;
import dev.blazer.files.ui.Row;
import dev.blazer.files.wire.ListingModel;

import java.nio.file.Files;
import java.nio.file.Path;
import java.nio.file.Paths;
import java.util.*;

/**
 * F12 after fix round 2: revalidate() is O(selected) now, but the guard that
 * runs when the user confirms Delete/Copy/Move, PaneFragment.jobSources ->
 * JobSources.build(entries, currentModelOf) (PaneFragment.kt:913-916, on the
 * main thread from the dialog button), calls ListingModel.findEntry for every
 * selected entry (JobSources.kt:43), and findEntry is a linear scan that
 * COPIES every name (ListingModel.kt:191-196, nameBytes = copyOfRange).
 * So select-all + Delete is O(n^2) name copies on the main thread.
 * Same app classes + host JNI library as study/09_review_proofs.
 */
public class P13_JobSourcesBuildCost {
    public static void main(String[] args) throws Exception {
        Path dir = Paths.get(args[0]).toAbsolutePath().resolve("big");
        Files.createDirectories(dir);
        int n = Integer.parseInt(args.length > 1 ? args[1] : "19000");
        for (int i = 0; i < n; i++) Files.write(dir.resolve(String.format("IMG_2026%06d.jpg", i)), new byte[0]);

        NativeBridge nb = NativeBridge.INSTANCE;
        long ctx = nb.nativeContextNew(2);
        PathBytes p = PathBytes.Companion.of(dir.toString());
        long id = nb.nativeList(ctx, PathBytes.Companion.localLocationOf(p), 0, false, false);
        ListingModel m = new ListingModel(nb.nativeListBytes(ctx, id));
        Map<PathBytes, ListingModel> dirs = Map.of(p, m);
        List<Row> rows = TreeBuilder.INSTANCE.build(p, Set.of(p), TreeBuilder.MAX_ROWS, dirs::get).getRows();
        System.out.printf("entries=%d rows=%d%n", m.getEntryCount(), rows.size());

        for (int sel : new int[]{100, 1000, 5000, n}) {
            Selection s = new Selection();
            if (sel == n) s.selectAllIn(p, new ArrayList<>(rows), m.visibleNameSet(), 0);
            else for (int i = 0; i < sel; i++) {
                Row r = rows.get(rows.size() - 1 - i);
                s.add(new SelectionEntry(r.getParentPath(), r.getRawName(), r.isDir(), r.getModel(), r.getEntryIndex(), 0));
            }
            List<SelectionEntry> entries = s.getAll();
            long t0 = System.nanoTime();
            List<byte[]> out = JobSources.INSTANCE.build(entries, dirs::get);
            long t1 = System.nanoTime();
            System.out.printf("JobSources.build with %6d selected: %10.1f ms  (%d sources)%n", sel, (t1 - t0) / 1e6, out.size());
        }
        System.out.println("RESULT: main-thread budget 16 ms/frame, ANR at 5 s; a phone is several times slower than this desktop JVM");
    }
}
