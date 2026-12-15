package net.dmsg.android.platform

import android.content.Context
import java.io.File

/** Key for intake only; it never wraps an account root or an exported password. */
class IncomingKeys(context: Context, root: File) : IncomingSealer {
    private val sealer = InstallationKeySealer(
        context = context,
        root = root,
        aliasNamespace = "incoming",
        aadPrefix = "dmsg/android-incoming/1",
        sentinelFile = "pending.sealed",
        initError = "INSTALLATION_MISMATCH",
        missingKeyError = "INCOMING_KEY_UNAVAILABLE",
        openError = "INTEGRITY_FAILED",
        requireUnlocked = true,
        maxPlaintextBytes = IncomingShareStore.PART,
    )
    override fun seal(scope: String, bytes: ByteArray): ByteArray = sealer.seal(bytes, scope)
    override fun open(scope: String, bytes: ByteArray): ByteArray = sealer.open(bytes, scope)
}
