// F — PathDanger (android/app/src/main/java/dev/blazer/files/logic/PathDanger.kt)
// run on the app's compiled devDebug class.  grade NONE = PaneActivity.confirmDestructive
// shows NO dialog at all for a Delete (it calls second() -> onConfirmed() directly);
// STRONG = one dialog; DOUBLE = two.  appDataDir is what PaneActivity passes
// (applicationInfo.dataDir = /data/user/0/dev.blazer.files).
//
// Host caveat: the host has no /data, /storage or /sdcard, so java.io.File
// canonicalisation leaves those spellings as they are; on the phone
// /data/user/0 -> /data/data and /sdcard -> /storage/emulated/0 resolve first.
// The symlink rows build real links in the work dir given as args[0].
import dev.blazer.files.logic.PathDanger;
import java.io.File;
import java.nio.file.*;

public class F_PathDanger {
    static final String APP = "/data/user/0/dev.blazer.files";

    static void row(String p) {
        String c = PathDanger.INSTANCE.canonical(p);
        System.out.printf("  %-62s %-7s canonical=%s%n", p, PathDanger.INSTANCE.grade(p, APP), c);
    }

    public static void main(String[] a) throws Exception {
        Path w = Paths.get(a[0]);
        System.out.println("F1  user storage (NONE = Delete runs with no dialog)");
        for (String p : new String[] {
                "/storage/emulated/0", "/storage/emulated/0/", "/storage/emulated/0/DCIM",
                "/storage", "/sdcard", "/sdcard/DCIM", "/mnt/user/0", "/mnt/user/0/emulated/0",
                "/storage/emulated/0/Android/data", "/storage/emulated/0/Android/data/com.whatsapp",
                "/data/data/com.termux/files/home", "/data/user/0/com.termux/files/home",
                "/data/data/com.termux/files/homeX", "/data/data/com.termux/files/home/.ssh"}) row(p);

        System.out.println("F2  system and app data spellings");
        for (String p : new String[] {
                "/", "/data", "/data/", "//data//system/", "/data/./system", "/data/system/packages.xml",
                "/data/user/0", "/data/user_de/0", "/data/data",
                "/data/data/com.android.providers.telephony/databases/mmssms.db",
                "/data/user/0/com.android.providers.contacts/databases/contacts2.db",
                "/data/user_de/0/com.android.providers.telephony",
                "/data/data/dev.blazer.files/files", "/data/user_de/0/dev.blazer.files", APP + "/files",
                "/data/media/0", "/data/media", "/data/local/tmp", "/mnt/pass_through/0/emulated/0",
                "/proc/1/root/data/system", "/proc/self/root/data/system",
                "/storage/emulated/0/../../../data/system", "/Data/System"}) row(p);

        System.out.println("F3  real symlinks (built under the work dir)");
        Path home = Files.createDirectories(w.resolve("home"));
        Path sys = home.resolve("sys");
        Path lnk = home.resolve("to-storage");
        Path lnkProc = home.resolve("to-proc1");
        Files.deleteIfExists(sys); Files.deleteIfExists(lnk); Files.deleteIfExists(lnkProc);
        Files.createSymbolicLink(sys, Paths.get("/sys/kernel"));
        Files.createSymbolicLink(lnk, Paths.get("/storage/emulated/0/x"));
        Files.createSymbolicLink(lnkProc, Paths.get("/proc/1/root/etc"));
        Path locked = Files.createDirectories(w.resolve("locked"));
        Path inner = Files.createDirectories(locked.resolve("inner"));
        Path innerLink = inner.resolve("l");
        Files.deleteIfExists(innerLink);
        Files.createSymbolicLink(innerLink, Paths.get("/sys/kernel"));
        new File(locked.toString()).setExecutable(false, false);
        new File(locked.toString()).setReadable(false, false);
        row(sys + "/x");                 // folder link -> system tree: N6 fixed
        row(home.toString());            // the folder itself (outside user storage on host)
        row(lnk.toString());             // a LINK in a STRONG folder, graded by its target
        row(lnkProc + "/passwd");        // link through a root-only magic link
        row(innerLink + "/x");           // link below a folder the app cannot traverse
        new File(locked.toString()).setExecutable(true, true);
        new File(locked.toString()).setReadable(true, true);
    }
}
