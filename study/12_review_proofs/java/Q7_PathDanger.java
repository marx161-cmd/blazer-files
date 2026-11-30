// Q7 — PathDanger (android/app/src/main/java/dev/blazer/files/logic/PathDanger.kt)
// run on the app's compiled class.  Columns: outsideUserStorage = strong dialog,
// hardBlocked = the second "system path" dialog.  appDataDir is what
// PaneActivity passes: applicationInfo.dataDir = /data/user/0/dev.blazer.files.
import dev.blazer.files.logic.PathDanger;

public class Q7_PathDanger {
    public static void main(String[] a) {
        String app = "/data/user/0/dev.blazer.files";
        String[] paths = {
            "/", "/data", "/data/", "/mnt", "/mnt/vendor/persist", "/metadata",
            "/data/system", "/data/system/packages.xml", "/data/system_ce/0/accounts_ce.db",
            "/data/system_de/0", "/data/misc/wifi", "/data/misc_ce/0", "/data/misc_de/0",
            "/data/vendor", "/data/property", "/data/user_de/0", "/data/data", "/data/user/0",
            "/data/data/dev.blazer.files/files/native", "/data/user_de/0/dev.blazer.files",
            "/data/user/0/dev.blazer.files/files/native", "/data/media/0/DCIM",
            "/mnt/pass_through/0/emulated/0/DCIM", "/system_ext", "/odm", "/vendor_dlkm",
            "/linkerconfig", "/data/adb", "//data//system", "/data/./system",
            "/data/data/com.termux/files/home/sys/packages.xml",
            "/data/data/com.termux/files/homeX",
            "/sdcard/../data/system",
        };
        System.out.printf("%-52s %-10s %s%n", "path", "strong", "second(hard)");
        for (String p : paths) {
            System.out.printf("%-52s %-10s %s%n", p, PathDanger.INSTANCE.outsideUserStorage(p),
                PathDanger.INSTANCE.hardBlocked(p, app));
        }
    }
}
