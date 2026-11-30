import dev.blazer.files.NativeBridge;
import dev.blazer.files.logic.PathBytes;
import dev.blazer.files.logic.SelectionEntry;
import dev.blazer.files.ui.Row;
import dev.blazer.files.wire.JobSnapshot;
import dev.blazer.files.wire.ListingModel;
import dev.blazer.files.wire.QuestionRecord;

import java.util.ArrayList;
import java.util.List;

/**
 * Shared plumbing for the 09 proofs.  Everything here calls the app's OWN
 * compiled classes (devDebug) and the host build of the real JNI library.
 * Where an app class cannot run on a plain JVM (it needs android.os.Handler /
 * Context: Core, Transfers, PaneFragment, PaneActivity) the one line it
 * executes is reproduced verbatim and the source line is cited.
 */
final class Fx {
    static final NativeBridge NB = NativeBridge.INSTANCE;

    static PathBytes pb(String s) { return PathBytes.Companion.of(s); }

    /** Core.local(path) == PathBytes.localLocationOf(path) (Core.kt:60). */
    static byte[] loc(PathBytes p) { return PathBytes.Companion.localLocationOf(p); }

    static final class Listed {
        final long id; final ListingModel model;
        Listed(long id, ListingModel model) { this.id = id; this.model = model; }
    }

    /** PaneFragment.ensureDir, local branch (PaneFragment.kt:334-345). */
    static Listed list(long ctx, PathBytes dir, boolean hidden) {
        long id = NB.nativeList(ctx, loc(dir), 0, false, hidden);
        if (id <= 0) throw new IllegalStateException("list " + dir + ": " + NB.nativeLastError());
        byte[] bytes = NB.nativeListBytes(ctx, id);
        return new Listed(id, new ListingModel(bytes));
    }

    /** PaneFragment.toggleSelection / selectOnly (PaneFragment.kt:462, :497). */
    static SelectionEntry entryOf(Row row) {
        return new SelectionEntry(row.getParentPath(), row.getRawName(), row.isDir(), row.getModel(), row.getEntryIndex());
    }

    /** Transfers.delete -> submit (Transfers.kt:129-130, :156-162). */
    static long submitDelete(long ctx, List<byte[]> sources) {
        return NB.nativeJobSubmit(ctx, JobSnapshot.JOB_DELETE, sources.get(0), sources.toArray(new byte[0][]), null);
    }

    /** Transfers.copy -> submit (Transfers.kt:114-127); target = Core.local(dest) (PaneActivity.kt:491). */
    static long submitCopy(long ctx, List<byte[]> sources, PathBytes dest, boolean move) {
        return NB.nativeJobSubmit(ctx, move ? JobSnapshot.JOB_MOVE : JobSnapshot.JOB_COPY, loc(dest),
                sources.toArray(new byte[0][]), null);
    }

    static JobSnapshot snap(long ctx, long job) {
        byte[] b = NB.nativeJobSnapshot(ctx, job);
        return b == null ? null : JobSnapshot.Companion.decode(b);
    }

    static JobSnapshot waitFinished(long ctx, long job, long ms) throws InterruptedException {
        long t0 = System.currentTimeMillis();
        JobSnapshot s = null;
        while (System.currentTimeMillis() - t0 < ms) {
            s = snap(ctx, job);
            if (s != null && s.isFinished()) return s;
            Thread.sleep(10);
        }
        return s;
    }

    static QuestionRecord waitQuestion(long ctx, long job, long ms) throws InterruptedException {
        long t0 = System.currentTimeMillis();
        while (System.currentTimeMillis() - t0 < ms) {
            byte[] b = NB.nativeJobQuestion(ctx, job);
            if (b != null && b.length > 0) {
                QuestionRecord q = QuestionRecord.Companion.decode(b);
                if (q != null) return q;
            }
            JobSnapshot s = snap(ctx, job);
            if (s != null && s.isFinished()) return null;
            Thread.sleep(10);
        }
        return null;
    }

    static String hex(byte[] b) {
        StringBuilder sb = new StringBuilder();
        for (byte x : b) {
            int v = x & 0xff;
            if (v >= 0x20 && v < 0x7f && v != '\\') sb.append((char) v); else sb.append(String.format("\\x%02x", v));
        }
        return sb.toString();
    }

    static List<Row> rowsOf(PathBytes parent, ListingModel m) {
        List<Row> out = new ArrayList<>();
        for (int i = 0; i < m.getPositions(); i++) out.add(Row.Companion.ofEntry(1, parent, m, m.entryIndexAt(i)));
        return out;
    }
}
