package net.dmsg.android.ui

import android.content.Context
import android.content.Intent
import net.dmsg.android.core.ClientController

internal fun Context.startActivitySafely(client: ClientController, intent: Intent, errorCode: String = "UNAVAILABLE"): Boolean =
    client.launchExternal(errorCode) { startActivity(intent) }

internal fun Context.sharePlainText(client: ClientController, text: String) {
    startActivitySafely(
        client,
        Intent.createChooser(Intent(Intent.ACTION_SEND).setType("text/plain").putExtra(Intent.EXTRA_TEXT, text), null),
    )
}
