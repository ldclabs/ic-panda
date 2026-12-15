package net.dmsg.android.platform

import android.content.Context
import java.io.File

/** Receipt-only key. Late payment callbacks may encrypt while the account is locked;
 * this key cannot open account contents or approve a purchase. */
class PlayPurchaseKeys(context: Context, root: File) : PurchaseSealer {
    private val sealer = InstallationKeySealer(
        context = context,
        root = root,
        aliasNamespace = "play.receipts",
        aadPrefix = "dmsg/android-play-receipts/1",
        sentinelFile = "purchases.sealed",
        initError = "PAYMENT_STORAGE_UNAVAILABLE",
        missingKeyError = "PAYMENT_STORAGE_UNAVAILABLE",
        openError = "PAYMENT_STORAGE_UNAVAILABLE",
    )
    override fun seal(bytes: ByteArray): ByteArray = sealer.seal(bytes)
    override fun open(bytes: ByteArray): ByteArray = sealer.open(bytes)
}
