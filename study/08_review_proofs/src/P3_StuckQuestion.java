import dev.blazer.files.NativeBridge;
import dev.blazer.files.wire.JobSnapshot;
import dev.blazer.files.wire.QuestionRecord;

import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.nio.file.Paths;

/**
 * Finding F4: every non-conflict question is shown by
 * PaneActivity.showErrorQuestion(), whose positive button answers A_RETRY.
 * The core does not allow RETRY for "into itself" (SKIP|CANCEL) nor for
 * "file vs folder" (SKIP|RENAME|CANCEL).  The answer is rejected, Transfers has
 * already marked the question as answered, so it is never shown again and the
 * job (and one of only two worker threads) stays parked forever.
 */
public class P3_StuckQuestion {
    static byte[] loc(String path) {
        byte[] p = path.getBytes(StandardCharsets.UTF_8);
        byte[] out = new byte[p.length + 1];
        System.arraycopy(p, 0, out, 1, p.length);
        return out;
    }

    static final NativeBridge NB = NativeBridge.INSTANCE;

    static QuestionRecord waitQuestion(long ctx, long job) throws Exception {
        long t0 = System.currentTimeMillis();
        while (System.currentTimeMillis() - t0 < 20_000) {
            byte[] b = NB.nativeJobQuestion(ctx, job);
            if (b != null && b.length > 0) return QuestionRecord.Companion.decode(b);
            Thread.sleep(10);
        }
        throw new IllegalStateException("no question");
    }

    static boolean check(long ctx, String label, long job) throws Exception {
        QuestionRecord q = waitQuestion(ctx, job);
        System.out.printf("%s: question kind=%d allowed=0x%x (RETRY allowed: %s)%n",
                label, q.getKind(), q.getAllowedAnswers(), q.allows(QuestionRecord.A_RETRY));
        // showErrorQuestion positive button: Transfers.answer(job, qid, A_RETRY, false)
        int rc = NB.nativeJobAnswer(ctx, job, q.getQuestionId(), QuestionRecord.A_RETRY, false, null);
        System.out.println("   answer(A_RETRY) rc=" + rc + "  native error: " + NB.nativeLastError());
        Thread.sleep(1500);
        JobSnapshot s = JobSnapshot.Companion.decode(NB.nativeJobSnapshot(ctx, job));
        boolean stuck = s.getState() == JobSnapshot.STATE_AWAITING_ANSWER;
        System.out.println("   1.5 s later: state=" + s.getState() + " (3 = AWAITING_ANSWER) -> stuck=" + stuck);
        NB.nativeJobCancel(ctx, job);    // clean up; the app has no path that does this
        return rc != 0 && stuck;
    }

    public static void main(String[] args) throws Exception {
        Path base = Paths.get(args[0]);
        long ctx = NB.nativeContextNew(2);

        // 1. move a folder into its own sub-folder (user error, easy with two panes)
        Path a = base.resolve("a");
        Files.createDirectories(a.resolve("sub"));
        long j1 = NB.nativeJobSubmit(ctx, JobSnapshot.JOB_MOVE, loc(a.resolve("sub").toString()),
                new byte[][]{loc(a.toString())}, null);
        boolean s1 = check(ctx, "move a -> a/sub", j1);

        // 2. copy a FILE named x into a folder that has a FOLDER named x
        Path src = base.resolve("src");
        Path dst = base.resolve("dst");
        Files.createDirectories(src);
        Files.createDirectories(dst.resolve("x"));
        Files.writeString(src.resolve("x"), "file");
        long j2 = NB.nativeJobSubmit(ctx, JobSnapshot.JOB_COPY, loc(dst.toString()),
                new byte[][]{loc(src.resolve("x").toString())}, null);
        boolean s2 = check(ctx, "copy file x onto folder x", j2);

        System.out.println(s1 && s2 ? "RESULT: F4 CONFIRMED - both jobs stay parked after the UI's Retry"
                                    : "RESULT: not (fully) reproduced");
        System.exit(s1 && s2 ? 0 : 1);
    }
}
