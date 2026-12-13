package net.dmsg.android.core

import org.junit.Assert.*
import org.junit.Test

class VaultConflictTest {
    @Test fun concealedDifferencesAreReviewableWithoutReturningEitherValue() {
        val field = ConflictField("password", "concealed", "Password", "Login", "first secret")
        val current = ConflictItem("item", "current", "Account", "", emptyList(), emptyList(), false, false, listOf(field))
        val copy = current.copy(revision = "other", fields = listOf(field.copy(value = "second secret")))
        val parts = conflictParts(VaultConflict(copy, current, listOf("password")))
        assertEquals(listOf("field:password"), parts.map { it.id })
        assertTrue(parts.single().hidden)
        assertFalse(parts.toString().contains("first secret")); assertFalse(parts.toString().contains("second secret"))
    }
    @Test fun fieldMetadataAndRemovalAreNotMistakenForIdenticalValues() {
        val field = ConflictField("site", "url", "Website", "Login", "https://example.test")
        val current = ConflictItem("item", "current", "Account", "", emptyList(), emptyList(), false, false, listOf(field))
        val copy = current.copy(revision = "other", fields = listOf(field.copy(label = "Production site")))
        assertEquals("field:site", conflictParts(VaultConflict(copy, current, emptyList())).single().id)
        assertEquals("—", conflictParts(VaultConflict(copy.copy(fields = emptyList()), current, emptyList())).single().other)
    }
    @Test fun browseWindowPreservesLoadedPagesAcrossSameQueryRefreshAndResetsOnFilterChange() {
        assertEquals(0u to 100u, vaultBrowseWindow(more = false, changed = false, existingCount = 0))
        assertEquals(100u to 100u, vaultBrowseWindow(more = true, changed = false, existingCount = 100))
        assertEquals(200u to 100u, vaultBrowseWindow(more = true, changed = false, existingCount = 200))
        assertEquals(0u to 200u, vaultBrowseWindow(more = false, changed = false, existingCount = 200))
        assertEquals(0u to 100u, vaultBrowseWindow(more = false, changed = true, existingCount = 200))
        assertEquals(0u to 10_000u, vaultBrowseWindow(more = false, changed = false, existingCount = 12_000))
    }
}
