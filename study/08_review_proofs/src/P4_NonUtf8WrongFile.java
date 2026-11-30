import dev.blazer.files.NativeBridge;
import dev.blazer.files.ui.Row;
import dev.blazer.files.wire.JobSnapshot;
import dev.blazer.files.wire.ListingModel;

import java.io.File;
import java.nio.charset.StandardCharsets;
import java.nio.file.Paths;

/**
 * Finding F7: names are decoded to String with UTF-8 replacement and paths are
 * rebuilt from that String (Core.join + Core.local).  A file whose raw name is
 * "a\xff.txt" becomes "a�.txt"; if a real file with that (valid UTF-8)
 * name exists in the same folder, every operation on the first one hits the
 * second one instead.
 *
 * run.sh creates both files with printf (Java cannot create the invalid name).
 * The Java side never touches the raw bytes: it lists through the bridge and
 * builds the delete target exactly the way the UI does.
 */
public class P4_NonUtf8WrongFile {
    static byte[] loc(String path) {
        byte[] p = path.getBytes(StandardCharsets.UTF_8);
        byte[] out = new byte[p.length + 1];
        System.arraycopy(p, 0, out, 1, p.length);
        return out;
    }

    public static void main(String[] args) throws Exception {
        NativeBridge nb = NativeBridge.INSTANCE;
        String dir = Paths.get(args[0]).toString();
        long ctx = nb.nativeContextNew(2);
        long id = nb.nativeList(ctx, loc(dir), 0, false, false);
        ListingModel m = new ListingModel(nb.nativeListBytes(ctx, id));
        String target = null;
        for (int pos = 0; pos < m.getPositions(); pos++) {
            int e = m.entryIndexAt(pos);
            boolean notUtf8 = (m.entryFlags(e) & ListingModel.ENTRY_NAME_NOT_UTF8) != 0;
            String name = m.name(e);
            System.out.printf("  entry name(as String)=%s  rawLen=%d  NAME_NOT_UTF8=%s%n",
                    name.replace("�", "<U+FFFD>"), m.nameLen(e), notUtf8);
            if (notUtf8) target = dir + "/" + name;        // Core.join(dir, row.name())
        }
        // user selects the invalid-name file and deletes it
        long job = nb.nativeJobSubmit(ctx, JobSnapshot.JOB_DELETE, loc(target), new byte[][]{loc(target)}, null);
        long t0 = System.currentTimeMillis();
        while (System.currentTimeMillis() - t0 < 20_000) {
            JobSnapshot s = JobSnapshot.Companion.decode(nb.nativeJobSnapshot(ctx, job));
            if (s.isFinished()) break;
            Thread.sleep(10);
        }
        System.out.println("after 'delete a\\xff.txt':");
        String[] left = new File(dir).list();
        boolean validGone = !new File(dir, "a�.txt").exists();
        for (String s : left) System.out.println("  remaining: " + s.replace("�", "<U+FFFD>") + "  (raw bytes on disk listed by run.sh)");
        System.out.println(validGone ? "RESULT: F7 CONFIRMED - the valid-UTF-8 file a\\uFFFD.txt was deleted instead"
                                     : "RESULT: not reproduced");
        System.exit(validGone ? 0 : 1);
    }
}
