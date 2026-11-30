import dev.blazer.files.logic.PathRules;

/**
 * S2 follow-up (system flavor): PathRules.canonicalize rejects "." and ".."
 * but keeps empty segments, so "//" spellings of blocked folders pass the
 * Kotlin path rules.  ExternalStorageProvider canonicalises the doc id
 * (getCanonicalFile), so the grant resolves to the blocked folder; what still
 * stops it is LocalDoc.providerBlocksTree (the provider's
 * FLAG_DIR_BLOCKS_OPEN_DOCUMENT_TREE, fail-closed), which this JVM proof
 * cannot exercise.  Pure function test of the app's own PathRules.
 */
public class P12_PathRulesEmptySegments {
    public static void main(String[] args) {
        String[] paths = {
            "/storage/emulated/0/Download",
            "/storage/emulated/0//Download",
            "/storage/emulated/0/Android/data",
            "/storage/emulated/0/Android//data",
            "/storage/emulated/0//Android/data/com.x",
            "/storage/emulated/0/",
            "/storage/emulated/0//",
        };
        boolean gap = false;
        for (String p : paths) {
            String c = PathRules.INSTANCE.canonicalize(p);
            String rel = PathRules.INSTANCE.primaryRelative(p, "/storage/emulated/0");
            boolean blocked = rel == null || PathRules.INSTANCE.blockedTreeRelative(rel);
            boolean restricted = rel != null && PathRules.INSTANCE.restrictedInitialRelative(rel);
            System.out.printf("%-42s canonical=%-40s rel=%-22s treeBlockedByRules=%-5s initialRestricted=%s%n",
                    p, c, rel == null ? "null" : "\"" + rel + "\"", blocked, restricted);
            if (p.contains("//") && !blocked) gap = true;
        }
        System.out.println(gap ? "RESULT: CONFIRMED - '//' spellings pass the path rules; only the provider flag blocks them"
                               : "RESULT: not reproduced");
    }
}
