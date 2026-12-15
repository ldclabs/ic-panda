package net.dmsg.android.ui

import android.icu.text.DisplayContext
import android.icu.text.RelativeDateTimeFormatter
import android.icu.util.ULocale
import androidx.compose.runtime.*
import kotlinx.coroutines.delay
import net.dmsg.android.R
import net.dmsg.android.platform.AppLanguage
import net.dmsg.android.platform.numericExpression
import net.dmsg.android.platform.str
import java.text.DateFormat
import java.text.NumberFormat
import java.time.Instant
import java.time.ZoneId
import java.time.temporal.ChronoUnit
import java.util.Date
import java.util.Locale
import java.util.TimeZone

/** Sleeps until the next upcoming deadline instead of ticking every second while idle. */
@Composable internal fun rememberDeadlineClock(vararg deadlines: ULong?): ULong {
    var now by remember { mutableStateOf(System.currentTimeMillis().toULong()) }
    LaunchedEffect(*deadlines) {
        while (true) {
            val current = System.currentTimeMillis().toULong()
            now = current
            val next = deadlines.filterNotNull().filter { it > current }.minOrNull() ?: break
            val wait = (next - current).coerceAtLeast(50uL).coerceAtMost(86_400_000uL).toLong()
            delay(wait)
        }
    }
    return now
}

private class LocaleFormatters(val locale: Locale, val zoneId: String) {
    val dateTimeMedium: DateFormat = DateFormat.getDateTimeInstance(DateFormat.MEDIUM, DateFormat.MEDIUM, locale)
    val dateTimeMediumShort: DateFormat = DateFormat.getDateTimeInstance(DateFormat.MEDIUM, DateFormat.SHORT, locale)
    val timeShort: DateFormat = DateFormat.getTimeInstance(DateFormat.SHORT, locale)
    val dateMedium: DateFormat = DateFormat.getDateInstance(DateFormat.MEDIUM, locale)
    val fileSizeNumber: NumberFormat = NumberFormat.getNumberInstance(locale).apply { maximumFractionDigits = 1 }
    val relative: RelativeDateTimeFormatter by lazy {
        RelativeDateTimeFormatter.getInstance(
            ULocale.forLocale(locale),
            null,
            RelativeDateTimeFormatter.Style.LONG,
            DisplayContext.CAPITALIZATION_FOR_BEGINNING_OF_SENTENCE,
        )
    }
    private val skeletons = HashMap<String, android.icu.text.DateFormat>(8)
    fun skeleton(pattern: String): android.icu.text.DateFormat =
        skeletons.getOrPut(pattern) { android.icu.text.DateFormat.getInstanceForSkeleton(pattern, locale) }
}

private val cachedFormatters = ThreadLocal<LocaleFormatters>()

private fun formatters(): LocaleFormatters {
    val locale = AppLanguage.locale()
    val zoneId = TimeZone.getDefault().id
    val existing = cachedFormatters.get()
    if (existing != null && existing.locale == locale && existing.zoneId == zoneId) return existing
    return LocaleFormatters(locale, zoneId).also(cachedFormatters::set)
}

internal fun formatDisplayTime(ms: ULong): String =
    if (ms > Long.MAX_VALUE.toULong()) str(R.string.text_unknown_d748bba)
    else runCatching { formatters().dateTimeMedium.format(Date(ms.toLong())) }.getOrDefault(str(R.string.text_unknown_d748bba))

internal fun formatRelativeTime(ms: ULong, now: Long = System.currentTimeMillis()): String {
    if (ms == 0uL || ms > Long.MAX_VALUE.toULong()) return str(R.string.text_unknown_d748bba)
    val fmt = formatters()
    val time = ms.toLong()
    val elapsed = now - time
    if (elapsed in 0 until 60_000) return fmt.relative.format(RelativeDateTimeFormatter.Direction.PLAIN, RelativeDateTimeFormatter.AbsoluteUnit.NOW)
    if (elapsed in 60_000 until 3_600_000) return fmt.relative.format((elapsed / 60_000).toDouble(), RelativeDateTimeFormatter.Direction.LAST, RelativeDateTimeFormatter.RelativeUnit.MINUTES)
    val zone = ZoneId.systemDefault()
    val days = ChronoUnit.DAYS.between(Instant.ofEpochMilli(time).atZone(zone).toLocalDate(), Instant.ofEpochMilli(now).atZone(zone).toLocalDate())
    val clock = fmt.timeShort.format(Date(time))
    return when (days) {
        0L -> fmt.relative.combineDateAndTime(fmt.relative.format(RelativeDateTimeFormatter.Direction.THIS, RelativeDateTimeFormatter.AbsoluteUnit.DAY), clock)
        1L -> fmt.relative.combineDateAndTime(fmt.relative.format(RelativeDateTimeFormatter.Direction.LAST, RelativeDateTimeFormatter.AbsoluteUnit.DAY), clock)
        else -> fmt.dateTimeMediumShort.format(Date(time))
    }
}

internal fun formatMessageClock(ms: ULong): String =
    if (ms == 0uL || ms > Long.MAX_VALUE.toULong()) "—" else formatters().timeShort.format(Date(ms.toLong()))

internal fun formatMessageDay(ms: ULong?): String =
    if (ms == null || ms == 0uL || ms > Long.MAX_VALUE.toULong()) "—" else formatters().dateMedium.format(Date(ms.toLong()))

internal fun formatListTime(ms: ULong?, now: Long = System.currentTimeMillis()): String {
    if (ms == null || ms == 0uL || ms > Long.MAX_VALUE.toULong()) return ""
    val zone = ZoneId.systemDefault()
    val date = Instant.ofEpochMilli(ms.toLong()).atZone(zone).toLocalDate()
    val today = Instant.ofEpochMilli(now).atZone(zone).toLocalDate()
    val days = ChronoUnit.DAYS.between(date, today)
    val skeleton = when {
        days == 0L -> "jm"
        days in 1L..6L -> "EEE"
        date.year == today.year -> "MMMd"
        else -> "yMMMd"
    }
    return formatters().skeleton(skeleton).format(Date(ms.toLong()))
}

private val sizeUnits = arrayOf("B", "KiB", "MiB", "GiB", "TiB", "PiB", "EiB")

internal fun formatFileSize(value: ULong): String {
    var amount = value.toDouble()
    var unit = 0
    while (amount >= 1024.0 && unit < sizeUnits.lastIndex) {
        amount /= 1024.0
        unit++
    }
    return numericExpression(formatters().fileSizeNumber.format(amount) + " " + sizeUnits[unit])
}
