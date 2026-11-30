package dev.blazer.files

import dev.blazer.files.ui.vanishedIds
import org.junit.Assert.assertEquals
import org.junit.Test

/**
 * The rules `NetSession.load` applies when the store changes under it.  A
 * removed place must be cleared in the bridge too: the native table keeps its
 * own copy of the secret.
 */
class NetSessionRulesTest {

    @Test
    fun aPlaceThatLeftTheStoreIsTheOnlyOneForgotten() {
        assertEquals(
            listOf(100, 102),
            vanishedIds(listOf(1, 100, 101, 102), setOf(1, 101)),
        )
        assertEquals(emptyList<Int>(), vanishedIds(listOf(1, 100), setOf(1, 100)))
        assertEquals(listOf(5), vanishedIds(listOf(5), emptySet()))
        // A place added since the last load is not "vanished".
        assertEquals(emptyList<Int>(), vanishedIds(emptyList(), setOf(7)))
    }
}
