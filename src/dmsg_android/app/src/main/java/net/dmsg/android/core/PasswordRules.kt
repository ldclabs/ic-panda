package net.dmsg.android.core

import java.text.BreakIterator
import java.text.Normalizer
import java.util.Locale

/** Whether a new password has the 12 characters, as a person counts them, that the core asks for. */
internal fun longPassword(value: String): Boolean {
    val characters = BreakIterator.getCharacterInstance(Locale.ROOT)
    characters.setText(Normalizer.normalize(value, Normalizer.Form.NFC))
    return (1..12).all { characters.next() != BreakIterator.DONE }
}
