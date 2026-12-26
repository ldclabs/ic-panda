package net.dmsg.android.ui

import net.dmsg.android.R
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class QrScannerNoticeTest {
    @Test fun selectsContextAppropriateNoticeForEachScannerTarget() {
        assertEquals(
            R.string.text_scanned_input_stays_in_this_draft_until_you_review_and_save_it_821789c,
            qrScannerNotice("otp:new:field_1"),
        )
        assertEquals(
            R.string.text_scanning_only_reads_the_request_review_the_account_device_and_per_4f5b558,
            qrScannerNotice("pair-approval"),
        )
        assertEquals(
            R.string.text_scanning_only_reads_the_request_review_the_account_device_and_per_4f5b558,
            qrScannerNotice("join-account"),
        )
        assertNull(qrScannerNotice("nearby-send-files"))
        assertNull(qrScannerNotice("channel-join"))
    }
}
