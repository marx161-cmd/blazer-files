import dev.blazer.files.logic.JobSources;
import dev.blazer.files.logic.PathBytes;
import dev.blazer.files.logic.Selection;
import dev.blazer.files.logic.TreeBuilder;
import dev.blazer.files.ui.Row;
import dev.blazer.files.wire.ListingModel;

import java.nio.file.Files;
import java.nio.file.Path;
import java.nio.file.Paths;
import java.util.*;

/**
 * NEW (performance, main thread): PaneFragment.rebuildRows runs
 * JobSources.revalidate whenever anything is selected (PaneFragment.kt:284).
 * revalidate scans every entry of the parent listing for every selected item,
 * copying each entry's name bytes (JobSources.kt:306-310, ListingModel.nameBytes
 * copies), i.e. O(selected x entries) allocations on the main thread, on every
 * listing, watch batch, sort and search poll.  TreeAdapter.setChecked (one tick)
 * also builds every row's path (TreeAdapter.kt:63-64).  Measured on a desktop
 * JVM (Ryzen 8600G); a phone is several times slower.
 */
public class P11_RevalidateCost {
    public static void main(String[] args) throws Exception {
        Path dir = Paths.get(args[0]).toAbsolutePath().resolve("big");
        Files.createDirectories(dir);
        int n = Integer.parseInt(args.length > 1 ? args[1] : "19000");
        for (int i = 0; i < n; i++) Files.write(dir.resolve(String.format("IMG_2026%06d.jpg", i)), new byte[0]);

        long ctx = Fx.NB.nativeContextNew(2);
        PathBytes p = Fx.pb(dir.toString());
        ListingModel m = Fx.list(ctx, p, false).model;
        Map<PathBytes, ListingModel> dirs = Map.of(p, m);
        long t0 = System.nanoTime();
        List<Row> rows = TreeBuilder.INSTANCE.build(p, Set.of(p), TreeBuilder.MAX_ROWS, dirs::get).getRows();
        long t1 = System.nanoTime();
        System.out.printf("entries=%d rows=%d partial=%s; TreeBuilder.build %.1f ms%n", m.getEntryCount(), rows.size(),
                m.isPartial(), (t1 - t0) / 1e6);

        // setChecked: every row's pathBytes once (lazy, so first time pays)
        t0 = System.nanoTime();
        int h = 0;
        for (Row r : rows) h ^= r.getPathBytes().hashCode();
        t1 = System.nanoTime();
        System.out.printf("one tick -> setChecked builds %d paths: %.1f ms%n", rows.size(), (t1 - t0) / 1e6);

        for (int sel : new int[]{1, 100, 1000, n}) {
            Selection s = new Selection();
            if (sel == n) s.selectAllIn(p, new ArrayList<>(rows));
            else for (int i = 0; i < sel; i++) s.toggle(Fx.entryOf(rows.get(rows.size() - 1 - i)));
            t0 = System.nanoTime();
            JobSources.INSTANCE.revalidate(s, dirs::get);
            t1 = System.nanoTime();
            System.out.printf("revalidate with %6d selected: %10.1f ms  (runs on main in every rebuildRows)%n", sel, (t1 - t0) / 1e6);
        }
        System.out.println("RESULT: see timings (main-thread budget per frame is 16 ms; ANR at 5 s)");
    }
}
