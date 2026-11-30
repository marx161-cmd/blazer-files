import dev.blazer.files.logic.JobSources;
import dev.blazer.files.logic.PathBytes;
import dev.blazer.files.logic.Selection;
import dev.blazer.files.logic.TreeBuilder;
import dev.blazer.files.ui.Row;
import dev.blazer.files.wire.JobSnapshot;
import dev.blazer.files.wire.ListingModel;

import java.nio.file.Files;
import java.nio.file.Path;
import java.nio.file.Paths;
import java.util.*;

/**
 * NEW: a ticked row that is no longer shown stays in the selection and is
 * deleted.  Path: show hidden on, tick ".secret" and "a.txt", hidden off.
 *
 * Hidden-off = PaneFragment.restartSort: nativeResort(... showHidden=false)
 * then model.reOrder(order) (PaneFragment.kt:669-679), then rebuildRows ->
 * TreeBuilder + JobSources.revalidate (:278, :284).  revalidate checks the
 * name against ALL entries of the listing (JobSources.kt:308), not the visible
 * order, so the hidden entry survives; Selection.clear() is never called on
 * this path.  The same holds for collapsing a root (onClick root branch,
 * :408-410, and up() :747-752: no selection.clear()) and for starting a search
 * (startSearch :784-790), which hide the ticked rows without unticking them.
 */
public class P9_InvisibleSelection {
    public static void main(String[] args) throws Exception {
        Path base = Paths.get(args[0]).toAbsolutePath();
        Path dir = base.resolve("dir");
        Files.createDirectories(dir);
        Files.writeString(dir.resolve("a.txt"), "a");
        Files.writeString(dir.resolve("b.txt"), "b");
        Files.writeString(dir.resolve(".secret"), "keys");

        long ctx = Fx.NB.nativeContextNew(2);
        PathBytes dirP = Fx.pb(dir.toString());
        Fx.Listed l = Fx.list(ctx, dirP, true);
        Map<PathBytes, ListingModel> dirs = new HashMap<>(Map.of(dirP, l.model));
        Set<PathBytes> expanded = Set.of(dirP);

        List<Row> rows = TreeBuilder.INSTANCE.build(dirP, expanded, TreeBuilder.MAX_ROWS, dirs::get).getRows();
        Selection sel = new Selection();
        for (Row r : rows) if (r.name().equals(".secret") || r.name().equals("a.txt")) sel.toggle(Fx.entryOf(r));
        System.out.println("hidden shown: rows=" + rows.size() + " ticked=" + sel.getSize());

        int[] order = Fx.NB.nativeResort(ctx, l.id, 0, false, false);
        l.model.reOrder(order);
        rows = TreeBuilder.INSTANCE.build(dirP, expanded, TreeBuilder.MAX_ROWS, dirs::get).getRows();
        int dropped = JobSources.INSTANCE.revalidate(sel, dirs::get);
        StringBuilder vis = new StringBuilder();
        for (Row r : rows) vis.append(r.name()).append(' ');
        System.out.println("hidden off: visible rows = [" + vis.toString().trim() + "], revalidate dropped " + dropped
                + ", selection still " + sel.getSize());

        JobSnapshot d = Fx.waitFinished(ctx, Fx.submitDelete(ctx, JobSources.INSTANCE.build(sel.getAll())), 10_000);
        boolean secretGone = !Files.exists(dir.resolve(".secret"));
        System.out.println("delete: state=" + d.getState() + "; .secret deleted although not shown: " + secretGone);
        System.out.println(secretGone ? "RESULT: CONFIRMED - an invisible ticked item is deleted" : "RESULT: not reproduced");
        System.exit(secretGone ? 0 : 1);
    }
}
