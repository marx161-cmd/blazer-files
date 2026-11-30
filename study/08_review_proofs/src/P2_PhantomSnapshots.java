import dev.blazer.files.NativeBridge;
import dev.blazer.files.wire.JobSnapshot;

import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.nio.file.Paths;
import java.util.List;

import kotlin.Pair;

/**
 * Finding F3: JobSnapshot.decodeAllWithNames() / decodeAll() treat the trailing name arena of
 * snapshot_all() as more 128-byte records.  Transfers.pollOnce() then inserts
 * phantom jobs (garbage id/state) into its map; a phantom whose state byte is not
 * 4/5/6 is "active" forever -> polling + foreground notification never stop.
 *
 * The app never calls nativeJobForget for jobs that finish while no one presses
 * "dismiss" (Transfers' linger cleanup only drops its own map entry), so the
 * arena only grows.
 */
public class P2_PhantomSnapshots {
    static byte[] loc(String path) {
        byte[] p = path.getBytes(StandardCharsets.UTF_8);
        byte[] out = new byte[p.length + 1];
        System.arraycopy(p, 0, out, 1, p.length);
        return out;
    }

    public static void main(String[] args) throws Exception {
        NativeBridge nb = NativeBridge.INSTANCE;
        Path base = Paths.get(args[0]);
        Path src = base.resolve("src");
        Path dst = base.resolve("dst");
        Files.createDirectories(src);
        Files.createDirectories(dst);
        long ctx = nb.nativeContextNew(2);
        int real = 3;
        for (int i = 0; i < real; i++) {
            // an ordinary long camera/download style name (~70 bytes)
            String name = "PXL_20261127_1830" + i + "_holiday_video_from_the_coast_with_friends_4k.mp4";
            Files.writeString(src.resolve(name), "x".repeat(1000));
            long job = nb.nativeJobSubmit(ctx, JobSnapshot.JOB_COPY, loc(dst.toString()),
                    new byte[][]{loc(src.resolve(name).toString())}, null);
            long t0 = System.currentTimeMillis();
            while (System.currentTimeMillis() - t0 < 20_000) {
                JobSnapshot s = JobSnapshot.Companion.decode(nb.nativeJobSnapshot(ctx, job));
                if (s.isFinished()) break;
                Thread.sleep(10);
            }
        }
        byte[] all = nb.nativeJobSnapshots(ctx);
        System.out.println("real jobs in the engine: " + real + ", buffer bytes: " + all.length
                + " (= " + real + "*128 + " + (all.length - real * 128) + " name bytes)");
        // What Transfers.pollOnce() calls, on the MAIN looper, without try/catch:
        boolean crashed = false;
        try {
            List<Pair<JobSnapshot, String>> decoded = JobSnapshot.Companion.decodeAllWithNames(all);
            System.out.println("decodeAllWithNames returned " + decoded.size() + " records");
        } catch (RuntimeException e) {
            crashed = true;
            System.out.println("decodeAllWithNames THREW " + e.getClass().getSimpleName() + ": " + e.getMessage());
            System.out.println("  -> in the app this is an uncaught exception in a main-thread Handler = process crash");
        }
        // Same record split without the name step (decodeAll): the phantom records themselves.
        List<JobSnapshot> recs = JobSnapshot.Companion.decodeAll(all);
        System.out.println("records split by the app: " + recs.size());
        int phantoms = 0, phantomActive = 0;
        for (JobSnapshot s : recs) {
            int st = s.getState();
            boolean active = st != 4 && st != 5 && st != 6;   // == Transfers.Job.isActive
            boolean phantom = s.getJobId() <= 0 || s.getJobId() > 1000;
            if (phantom) {
                phantoms++;
                if (active) phantomActive++;
            }
            System.out.printf("  jobId=%-22d state=%-3d flags=0x%02x isActive=%-5s %s%n",
                    s.getJobId(), st, s.getFlags(), active, phantom ? "<-- PHANTOM" : "");
        }
        System.out.println(phantoms > 0
                ? "RESULT: F3 CONFIRMED - " + phantoms + " phantom job(s), " + phantomActive
                  + " of them permanently 'active'" + (crashed ? "; name decoding throws (main-thread crash)" : "")
                : "RESULT: not reproduced");
        System.exit(phantoms > 0 || crashed ? 0 : 1);
    }
}
