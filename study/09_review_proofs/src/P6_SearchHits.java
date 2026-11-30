import dev.blazer.files.logic.PathBytes;
import dev.blazer.files.ui.SearchHitRow;
import dev.blazer.files.wire.ListingModel;

import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.nio.file.Paths;

/**
 * NEW: search hits below the top level throw inside PaneFragment.pollSearch.
 *
 * The bridge returns each hit's name RELATIVE to the search root
 * (wireext.rs:209-217, e.g. "sub/report.txt").  pollSearch builds
 * SearchHitRow(relativeNameBytes = model.nameBytes(entry), rootPath = root)
 * (PaneFragment.kt:829-838), whose pathBytes = rootPath.child(nameBytes)
 * (TreeModel.kt:31) and PathBytes.child requires a name WITHOUT '/'
 * (PathBytes.kt:45).  The IllegalArgumentException escapes drain() on the IO
 * thread, Core.submit logs it, and every hit of that batch - including the
 * top-level ones - is lost.  This program replays pollSearch's drain() loop
 * verbatim on a real search.
 */
public class P6_SearchHits {
    public static void main(String[] args) throws Exception {
        Path base = Paths.get(args[0]).toAbsolutePath();
        Files.createDirectories(base.resolve("sub/deeper"));
        Files.writeString(base.resolve("report-top.txt"), "1");
        Files.writeString(base.resolve("sub/report-sub.txt"), "2");
        Files.writeString(base.resolve("sub/deeper/report-deep.txt"), "3");

        long ctx = Fx.NB.nativeContextNew(2);
        PathBytes root = Fx.pb(base.toString());
        long h = Fx.NB.nativeSearchStart(ctx, Fx.loc(root), "report".getBytes(StandardCharsets.UTF_8), 5000);
        long t0 = System.currentTimeMillis();
        while (!Fx.NB.nativeSearchDone(h) && System.currentTimeMillis() - t0 < 10_000) Thread.sleep(10);
        byte[] batch = Fx.NB.nativeSearchPoll(ctx, h);
        ListingModel model = new ListingModel(batch);
        System.out.println("hits in the batch: " + model.getPositions());
        for (int pos = 0; pos < model.getPositions(); pos++) {
            int e = model.entryIndexAt(pos);
            System.out.println("  raw hit name: \"" + Fx.hex(model.nameBytes(e)) + "\"");
        }
        int built = 0;
        Throwable thrown = null;
        try {
            // == drain() in PaneFragment.pollSearch
            for (int pos = 0; pos < model.getPositions(); pos++) {
                int entry = model.entryIndexAt(pos);
                if (entry < 0) continue;
                new SearchHitRow(model.nameBytes(entry), root, model.isDir(entry),
                        model.isDir(entry) ? 0 : model.size(entry), model.mtimeNs(entry), null);
                built++;
            }
        } catch (Throwable t) {
            thrown = t;
        }
        Fx.NB.nativeSearchFree(h);
        System.out.println("SearchHitRow built before the throw: " + built + ", thrown: " + thrown);
        boolean confirmed = thrown instanceof IllegalArgumentException;
        System.out.println(confirmed
                ? "RESULT: CONFIRMED - drain() throws on the first nested hit; the whole batch (all "
                  + model.getPositions() + " hits) never reaches searchRows"
                : "RESULT: not reproduced");
        System.exit(confirmed ? 0 : 1);
    }
}
