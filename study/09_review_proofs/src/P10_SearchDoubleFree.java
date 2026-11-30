import dev.blazer.files.logic.PathBytes;

import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.nio.file.Paths;

/**
 * NEW: the native call sequence PaneFragment produces when a search finishes
 * and the user cancels / navigates / leaves inside the same poll round:
 *
 *   pollSearch IO task: nativeSearchDone(h) == true          (PaneFragment.kt:844)
 *   main: cancelSearch() -> Core.io { nativeSearchFree(h) }   (:869-876, searchHandle still == h)
 *   main: poll callback sees generation != searchGeneration and done
 *         -> Core.io { nativeSearchFree(h) }                  (:850-851)
 *
 * blazer_search_free does Arc::from_raw + drop (abi.rs:521-528), so the
 * second call drops an Arc whose memory is already freed.  This program
 * makes exactly those two calls, then starts a few more searches (which
 * allocate objects of the same size) to show the heap damage.  Run it in its
 * own JVM: the expected outcome is an abort/crash, not a clean exit.
 */
public class P10_SearchDoubleFree {
    public static void main(String[] args) throws Exception {
        Path base = Paths.get(args[0]).toAbsolutePath();
        Files.createDirectories(base);
        Files.writeString(base.resolve("needle.txt"), "x");
        long ctx = Fx.NB.nativeContextNew(2);
        PathBytes root = Fx.pb(base.toString());
        byte[] q = "needle".getBytes(StandardCharsets.UTF_8);
        for (int round = 0; round < 50; round++) {
            long h = Fx.NB.nativeSearchStart(ctx, Fx.loc(root), q, 10);
            while (!Fx.NB.nativeSearchDone(h)) Thread.sleep(1);
            Fx.NB.nativeSearchFree(h);   // cancelSearch()
            Fx.NB.nativeSearchFree(h);   // stale poll callback
            for (int k = 0; k < 4; k++) {
                long h2 = Fx.NB.nativeSearchStart(ctx, Fx.loc(root), q, 10);
                while (!Fx.NB.nativeSearchDone(h2)) Thread.sleep(1);
                Fx.NB.nativeSearchPoll(ctx, h2);
                Fx.NB.nativeSearchFree(h2);
            }
            System.out.println("round " + round + " survived");
        }
        System.out.println("RESULT: no crash observed in 50 rounds (the double free is still undefined behaviour)");
    }
}
