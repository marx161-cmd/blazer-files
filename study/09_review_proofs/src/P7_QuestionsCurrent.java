import dev.blazer.files.logic.AnswerOption;
import dev.blazer.files.logic.Answers;
import dev.blazer.files.wire.JobSnapshot;
import dev.blazer.files.wire.QuestionRecord;

import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.nio.file.Paths;
import java.util.ArrayList;
import java.util.List;

/**
 * R1 / old proof P3, redone against the CURRENT decision code.
 *
 * The old P3 hard-coded the old dialog's A_RETRY.  This one asks the app's own
 * Answers.offered(q) / Answers.dismissBit(q) - exactly what
 * PaneActivity.askQuestion (PaneActivity.kt:767-833) turns into buttons and
 * into the Back/outside/dismiss answer - and sends each one through the real
 * nativeJobAnswer (what Transfers.answer calls, Transfers.kt:207-214).  For
 * Rename it sends the text the dialog pre-fills (suggestedName, else srcName;
 * PaneActivity.kt:801, :812-814).  Every button and the dismiss path get a
 * fresh job.  A job counts as stuck if it is still AWAITING_ANSWER on the same
 * question 3 s after an accepted answer, or if the answer is rejected.
 */
public class P7_QuestionsCurrent {
    interface Scenario { long start(long ctx, Path dir) throws Exception; }

    static long copy(long ctx, Path src, Path dst, boolean move) {
        return Fx.NB.nativeJobSubmit(ctx, move ? JobSnapshot.JOB_MOVE : JobSnapshot.JOB_COPY,
                Fx.loc(Fx.pb(dst.toString())), new byte[][]{Fx.loc(Fx.pb(src.toString()))}, null);
    }

    static int stuck = 0, tried = 0;

    static void run(long ctx, Path base, String label, Scenario sc) throws Exception {
        Path probeDir = base.resolve(label.replaceAll("[^a-z]", "_") + "_probe");
        Files.createDirectories(probeDir);
        long probe = sc.start(ctx, probeDir);
        QuestionRecord q0 = Fx.waitQuestion(ctx, probe, 10_000);
        if (q0 == null) { System.out.println(label + ": no question asked (job state " + Fx.snap(ctx, probe).getState() + ")"); return; }
        Fx.NB.nativeJobCancel(ctx, probe);
        List<AnswerOption> offered = Answers.INSTANCE.offered(q0);
        List<Integer> bits = new ArrayList<>();
        StringBuilder labels = new StringBuilder();
        for (AnswerOption o : offered) { bits.add(o.getBit()); labels.append(o.getLabel()).append(' '); }
        int dismiss = Answers.INSTANCE.dismissBit(q0);
        bits.add(-dismiss); // negative = dismiss path
        System.out.printf("%s: kind=%d allowed=0x%x offered=[%s] dismiss=0x%x%n", label, q0.getKind(),
                q0.getAllowedAnswers(), labels.toString().trim(), dismiss);
        int n = 0;
        for (int b : bits) {
            int bit = Math.abs(b);
            Path d = base.resolve(label.replaceAll("[^a-z]", "_") + "_" + (n++));
            Files.createDirectories(d);
            long job = sc.start(ctx, d);
            QuestionRecord q = Fx.waitQuestion(ctx, job, 10_000);
            byte[] rename = null;
            if (bit == QuestionRecord.A_RENAME) {
                String t = q.getSuggestedName().isEmpty() ? q.getSrcName() : q.getSuggestedName();
                rename = t.isBlank() ? null : t.getBytes(StandardCharsets.UTF_8);
            }
            int rc = Fx.NB.nativeJobAnswer(ctx, job, q.getQuestionId(), bit, false, rename);
            Thread.sleep(3000);
            JobSnapshot s = Fx.snap(ctx, job);
            boolean sameQ = s.getState() == JobSnapshot.STATE_AWAITING_ANSWER && s.getQuestionId() == q.getQuestionId();
            boolean bad = rc != 0 || sameQ;
            tried++;
            if (bad) stuck++;
            System.out.printf("   %-8s 0x%02x rc=%d -> state=%d%s%s%n", b < 0 ? "dismiss" : "button", bit, rc, s.getState(),
                    s.getState() == JobSnapshot.STATE_AWAITING_ANSWER ? (sameQ ? " SAME QUESTION (stuck)" : " (next question)") : "",
                    bad ? "  <-- STUCK" : "");
            if (!s.isFinished()) Fx.NB.nativeJobCancel(ctx, job);
        }
    }

    public static void main(String[] args) throws Exception {
        Path base = Paths.get(args[0]).toAbsolutePath();
        long ctx = Fx.NB.nativeContextNew(2);

        run(ctx, base, "move a into a/sub", (c, d) -> {
            Files.createDirectories(d.resolve("a/sub"));
            return copy(c, d.resolve("a"), d.resolve("a/sub"), true);
        });
        run(ctx, base, "copy file x onto folder x", (c, d) -> {
            Files.createDirectories(d.resolve("src")); Files.createDirectories(d.resolve("dst/x"));
            Files.writeString(d.resolve("src/x"), "file");
            return copy(c, d.resolve("src/x"), d.resolve("dst"), false);
        });
        run(ctx, base, "copy folder x onto file x", (c, d) -> {
            Files.createDirectories(d.resolve("src/x")); Files.createDirectories(d.resolve("dst"));
            Files.writeString(d.resolve("src/x/in.txt"), "in"); Files.writeString(d.resolve("dst/x"), "file");
            return copy(c, d.resolve("src/x"), d.resolve("dst"), false);
        });
        run(ctx, base, "copy file onto file", (c, d) -> {
            Files.createDirectories(d.resolve("src")); Files.createDirectories(d.resolve("dst"));
            Files.writeString(d.resolve("src/f.txt"), "NEW"); Files.writeString(d.resolve("dst/f.txt"), "OLD");
            return copy(c, d.resolve("src/f.txt"), d.resolve("dst"), false);
        });
        run(ctx, base, "move folder onto folder", (c, d) -> {
            Files.createDirectories(d.resolve("src/d")); Files.createDirectories(d.resolve("dst/d"));
            Files.writeString(d.resolve("src/d/a"), "a"); Files.writeString(d.resolve("dst/d/b"), "b");
            return copy(c, d.resolve("src/d"), d.resolve("dst"), true);
        });
        run(ctx, base, "copy file into its own folder", (c, d) -> {
            Files.writeString(d.resolve("same.txt"), "x");
            return copy(c, d.resolve("same.txt"), d, false);
        });
        run(ctx, base, "move file into its own folder", (c, d) -> {
            Files.writeString(d.resolve("same.txt"), "x");
            return copy(c, d.resolve("same.txt"), d, true);
        });

        System.out.println();
        System.out.println(stuck == 0
                ? "RESULT: R1 decision path FIXED - all " + tried + " offered/dismiss answers accepted, no job parked"
                : "RESULT: " + stuck + " of " + tried + " answers leave a job parked");
        System.exit(stuck == 0 ? 0 : 1);
    }
}
