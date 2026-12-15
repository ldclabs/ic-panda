package net.dmsg.android.platform

import kotlinx.serialization.json.*
import net.dmsg.android.core.*
import java.io.File
import java.io.FileOutputStream
import java.io.InputStream
import java.security.MessageDigest
import java.security.SecureRandom
import java.util.UUID
import javax.crypto.Cipher
import javax.crypto.spec.GCMParameterSpec
import javax.crypto.spec.SecretKeySpec

interface IncomingSealer {
    fun seal(scope: String, bytes: ByteArray): ByteArray
    fun open(scope: String, bytes: ByteArray): ByteArray
}
data class IncomingShare(val id: String, val name: String, val mime: String, val size: Long, val digest: String, val parts: Int, val account: String? = null, val folder: String? = null, val batch: String? = null) {
    val complete get() = transferHex(digest)
    val reviewGroup get() = if (complete && account == null) batch ?: id else id

    // Photo providers can give identical bytes a different name on each delivery.
    fun canBeSameFile(other: IncomingShare) = (name == other.name && mime == other.mime) ||
        (batch == null && other.batch == null && mime.startsWith("image/") && other.mime.startsWith("image/"))
    fun matchesFile(other: IncomingShare) = digest.isNotEmpty() && digest == other.digest && size == other.size && canBeSameFile(other)
}
data class SharedReceipt(val fingerprint: String, val id: String, val at: Long)
private data class IncomingIndex(val entries: List<IncomingShare> = emptyList(), val receipts: List<SharedReceipt> = emptyList(), val needsReview: Boolean = false, val batch: String? = null)

/** Encrypted intake only. This store cannot open a workspace or choose an account. */
class IncomingShareStore(val root: File, private val box: IncomingSealer) {
    private val index get() = File(root, "pending.sealed")

    init {
        check(root.mkdirs() || root.isDirectory)
        synchronized(lock) {
            // Keep the unclaimed inbox separate from imports that have a destination.
            val value = read()
            val kept = mutableListOf<IncomingShare>()
            val duplicates = mutableMapOf<String, String>()
            for (item in value.entries.filter { it.account == null }) {
                val original = kept.firstOrNull(item::matchesFile)
                if (original == null) kept += item else duplicates[item.id] = original.id
            }
            if (duplicates.isNotEmpty()) {
                // Keep the originals indexed. An interrupted cleanup can run again on open.
                duplicates.keys.forEach { check(directory(it).deleteRecursively()) { "FILE_UNAVAILABLE" } }
                val receipts = value.receipts.map { receipt -> duplicates[receipt.id]?.let { receipt.copy(id = it) } ?: receipt }
                save(value.copy(entries = value.entries.filterNot { it.id in duplicates }, receipts = receipts))
            }
        }
    }

    private fun read(): IncomingIndex {
        if (!index.exists()) return IncomingIndex()
        check(index.length() in 1..256L * 1024) { "INTEGRITY_FAILED" }
        val plain = box.open("index", index.readBytes())
        try {
            val value = Json.parseToJsonElement(plain.toString(Charsets.UTF_8)).objectValue()
            val entries = value.rows("entries").map { row ->
                IncomingShare(row.required("id"), row.required("name"), row.required("mime"), row.requiredUnsigned("size").also { check(it <= MAX_FILE.toULong()) }.toLong(), row.required("digest"), row.requiredUInt("parts").toInt(), row.text("account"), row.text("folder"), row.text("batch")).also(::validate)
            }
            check(entries.size <= 10 && entries.map { it.id }.distinct().size == entries.size && entries.sumOf { it.size } <= MAX_TOTAL) { "INTEGRITY_FAILED" }
            val receipts = value.rows("receipts").map { SharedReceipt(it.required("fingerprint"), it.required("id"), it.requiredUnsigned("at").toLong()).also { receipt -> check(transferHex(receipt.fingerprint) && uuid(receipt.id) && receipt.at >= 0) } }
            check(receipts.size <= 256) { "INTEGRITY_FAILED" }
            return IncomingIndex(entries, receipts, value.requiredFlag("needs_review"), value.text("batch"))
        } finally { plain.fill(0) }
    }
    private fun save(value: IncomingIndex) {
        val data = buildJsonObject {
            put("needs_review", value.needsReview)
            value.batch?.let { put("batch", it) }
            putJsonArray("entries") { value.entries.forEach { item -> add(buildJsonObject {
                put("id", item.id); put("name", item.name); put("mime", item.mime); put("size", item.size); put("digest", item.digest); put("parts", item.parts)
                put("account", item.account?.let(::JsonPrimitive) ?: JsonNull); put("folder", item.folder?.let(::JsonPrimitive) ?: JsonNull)
                item.batch?.let { put("batch", it) }
            }) } }
            putJsonArray("receipts") { value.receipts.forEach { receipt -> add(buildJsonObject { put("fingerprint", receipt.fingerprint); put("id", receipt.id); put("at", receipt.at) }) } }
        }.toString().toByteArray()
        try { PrivateFiles.atomicWrite(index, box.seal("index", data)); indexRevision++ } finally { data.fill(0) }
    }
    fun list(): List<IncomingShare> = synchronized(lock) { read().entries }
    fun summary(): Triple<Int, Boolean, String?> = synchronized(lock) {
        val value = read()
        Triple(value.entries.size, value.needsReview && value.entries.isNotEmpty(), value.batch)
    }
    fun pendingReview(): Boolean = synchronized(lock) { read().let { it.needsReview && it.entries.isNotEmpty() } }
    fun acknowledgeReview() = synchronized(lock) { save(read().copy(needsReview = false)) }

    /** Provider size is a bound when supplied; all bytes are sealed before disk. */
    fun beginBatch(batch: String) = synchronized(lock) {
        check(uuid(batch)) { "INVALID_INPUT" }
        save(read().copy(batch = batch, needsReview = false))
    }

    fun currentBatch() = synchronized(lock) { read().batch }

    fun finishBatch(batch: String) = synchronized(lock) {
        val index = read()
        check(index.batch == batch) { "CANCELLED" }
        retire(index, index.entries.filter { it.account == null && it.batch != batch })
        Unit
    }

    // An imported file keeps its idempotency receipt. An abandoned or sent copy can be shared afresh.
    private fun retire(value: IncomingIndex, items: List<IncomingShare>): IncomingIndex {
        if (items.isEmpty()) return value
        val ids = items.map { it.id }.toSet()
        val next = value.copy(entries = value.entries.filterNot { it.id in ids }, receipts = value.receipts.filterNot { it.id in ids })
        save(next)
        ids.forEach { check(directory(it).deleteRecursively()) { "FILE_UNAVAILABLE" } }
        return next
    }

    fun stage(input: InputStream, name: String, mime: String, expected: Long?, sourceHash: String, batch: String? = null, current: () -> Boolean): IncomingShare? {
        check(transferHex(sourceHash) && (expected == null || expected in 0..MAX_FILE)) { "FILE_LIMIT" }
        val provisional = IncomingShare(UUID.randomUUID().toString(), safeName(name), mime.take(128), expected ?: MAX_FILE, "", 0, batch = batch)
        val directory = synchronized(lock) {
            var existing = read()
            fun hasRoom() = existing.entries.size < 10 && existing.entries.sumOf { it.size } + provisional.size <= MAX_TOTAL && root.usableSpace > provisional.size + 8 * 1024 * 1024
            if (batch != null) {
                check(existing.batch == batch) { "CANCELLED" }
                for (old in existing.entries.filter { it.account == null && it.batch != batch }.sortedBy { it.canBeSameFile(provisional) }) {
                    if (hasRoom()) break
                    existing = retire(existing, listOf(old))
                }
            }
            if (hasRoom()) {
                save(existing.copy(entries = existing.entries + provisional, needsReview = true))
                directory(provisional.id)
            } else {
                // Even a full queue can recognize a pending copy without reserving disk space.
                check(existing.entries.any { it.account == null && it.complete && it.canBeSameFile(provisional) && (expected == null || expected == it.size) }) { "FILE_LIMIT" }
                null
            }
        }
        var committed = false
        val dek = if (directory != null) ByteArray(32).also(SecureRandom()::nextBytes) else null
        var checkedRevision = synchronized(lock) { indexRevision }
        try {
            if (directory != null && dek != null) {
                PrivateFiles.atomicWrite(File(directory, "dek"), box.seal(provisional.id + ":dek", dek), sync = false)
            }
            val dekKey = dek?.let { SecretKeySpec(it, "AES") }
            val hash = MessageDigest.getInstance("SHA-256")
            val buffer = ByteArray(PART)
            var size = 0L; var parts = 0
            try {
                while (true) {
                    check(current()) { "CANCELLED" }
                    var count = 0
                    while (count < buffer.size) {
                        check(current()) { "CANCELLED" }
                        val read = input.read(buffer, count, buffer.size - count)
                        if (read < 0) break
                        if (read == 0) continue
                        count += read
                    }
                    if (count == 0) break
                    size += count; check(size <= (expected ?: MAX_FILE)) { "FILE_LIMIT" }
                    hash.update(buffer, 0, count)
                    if (directory != null && dekKey != null) {
                        val encrypted = sealWithDek(dekKey, provisional.id + ":" + parts, buffer, count)
                        val live = synchronized(lock) {
                            if (indexRevision == checkedRevision) true
                            else {
                                checkedRevision = indexRevision
                                read().entries.any { it.id == provisional.id }
                            }
                        }
                        check(live) { "CANCELLED" }
                        PrivateFiles.atomicWrite(File(directory, parts.toString()), encrypted, sync = false)
                    }
                    parts++
                }
            } finally { buffer.fill(0) }
            check(current() && (expected == null || size == expected)) { "SOURCE_CHANGED" }
            val digest = hash.digest().joinToString("") { "%02x".format(it) }
            val fingerprint = CipherTransferStore.digest((sourceHash + ":" + digest + ":" + provisional.name).toByteArray())
            val now = System.currentTimeMillis()
            synchronized(lock) {
                val existing = read()
                check(batch == null || existing.batch == batch) { "CANCELLED" }
                check(directory == null || existing.entries.any { it.id == provisional.id }) { "CANCELLED" }
                val receipts = existing.receipts.filter { now >= it.at && now - it.at < 86_400_000 }
                val incoming = provisional.copy(size = size, digest = digest, parts = parts)
                val pending = existing.entries.firstOrNull { it.account == null && incoming.matchesFile(it) }
                val receipt = receipts.firstOrNull { it.fingerprint == fingerprint }
                // A receipt for a pending copy can only reuse compatible, unclaimed content.
                val received = receipt != null && existing.entries.none {
                    it.id == receipt.id && (it.account != null || !incoming.matchesFile(it))
                }
                val item = if (pending != null || received) {
                    if (directory != null) check(directory.deleteRecursively()) { "FILE_UNAVAILABLE" }
                    null
                } else {
                    check(directory != null) { "FILE_LIMIT" }
                    incoming.also(::validate)
                }
                val receiptId = pending?.id ?: item?.id
                val updatedReceipts = if (receiptId != null && receipt?.id != receiptId) {
                    (receipts - listOfNotNull(receipt) + SharedReceipt(fingerprint, receiptId, now)).takeLast(256)
                } else receipts
                val entries = existing.entries.mapNotNull { if (it.id == provisional.id) item else it }.toMutableList()
                if (pending != null && batch != null && pending.batch != batch) {
                    entries.remove(pending)
                    entries.add(pending.copy(batch = batch))
                }
                save(existing.copy(entries = entries, receipts = updatedReceipts, needsReview = existing.needsReview || pending != null))
                committed = true
                return item
            }
        } finally {
            dek?.fill(0)
            if (!committed && directory != null) {
                synchronized(lock) {
                    check(directory.deleteRecursively()) { "FILE_UNAVAILABLE" }
                    val value = read()
                    if (value.entries.any { it.id == provisional.id }) save(value.copy(entries = value.entries.filterNot { it.id == provisional.id }))
                }
            }
        }
    }
    fun claim(id: String, account: String, folder: String): IncomingShare = synchronized(lock) {
        check(validAccount(account) && folder.length in 1..128) { "INVALID_INPUT" }
        val value = read()
        val item = value.entries.single { it.id == id }
        check(item.complete && (item.account == null || item.account == account)) { "WRONG_ACCOUNT" }
        if (item.account != null) return item // A retry keeps the original destination.
        val chosen = item.copy(account = account, folder = folder)
        save(value.copy(entries = value.entries.map { if (it.id == id) chosen else it })); chosen
    }
    fun materialize(item: IncomingShare, destination: File, current: () -> Boolean) {
        val dek = synchronized(lock) {
            validate(item)
            check(item.complete && read().entries.any { it == item }) { "NOT_FOUND" }
            openDek(item)
        }
        var finished = false
        try {
            val dekKey = dek?.let { SecretKeySpec(it, "AES") }
            val hash = MessageDigest.getInstance("SHA-256"); var size = 0L
            FileOutputStream(destination).use { output ->
                for (part in 0 until item.parts) {
                    check(current()) { "CANCELLED" }
                    val bytes = plainPart(item, part, dekKey)
                    try { size += bytes.size; check(size <= item.size) { "INTEGRITY_FAILED" }; hash.update(bytes); output.write(bytes) }
                    finally { bytes.fill(0) }
                }
                output.fd.sync()
            }
            check(current() && size == item.size && hash.digest().joinToString("") { "%02x".format(it) } == item.digest) { "INTEGRITY_FAILED" }
            finished = true
        } finally {
            dek?.fill(0)
            if (!finished) destination.delete()
        }
    }
    fun preview(item: IncomingShare): String? = synchronized(lock) {
        if (!item.complete || !item.mime.startsWith("text/") || item.parts == 0 || read().entries.none { it == item }) return null
        val dek = openDek(item)
        try {
            val bytes = plainPart(item, 0, dek?.let { SecretKeySpec(it, "AES") })
            try { bytes.copyOf(minOf(bytes.size, 128 * 1024)).toString(Charsets.UTF_8) } finally { bytes.fill(0) }
        } finally { dek?.fill(0) }
    }
    fun image(item: IncomingShare): ByteArray = synchronized(lock) {
        check(item.complete && item.mime.startsWith("image/") && item.size <= 8 * 1024 * 1024 && read().entries.any { it == item }) { "FILE_LIMIT" }
        val dek = openDek(item)
        val dekKey = dek?.let { SecretKeySpec(it, "AES") }
        val output = java.io.ByteArrayOutputStream(item.size.toInt())
        try {
            for (part in 0 until item.parts) {
                val bytes = plainPart(item, part, dekKey)
                try { check(output.size() + bytes.size <= item.size); output.write(bytes) } finally { bytes.fill(0) }
            }
            output.toByteArray().also { check(it.size.toLong() == item.size && CipherTransferStore.digest(it) == item.digest) { "INTEGRITY_FAILED" } }
        } finally { dek?.fill(0); output.close() }
    }
    fun nearbyChunk(item: IncomingShare, offset: ULong, length: UInt): ByteArray = synchronized(lock) {
        check(item.complete && read().entries.any { it == item }) { "NOT_FOUND" }
        check(offset < item.size.toULong() && offset % PART.toULong() == 0uL) { "INVALID_INPUT" }
        val dek = openDek(item)
        try {
            val bytes = plainPart(item, (offset / PART.toULong()).toInt(), dek?.let { SecretKeySpec(it, "AES") })
            check(bytes.size.toUInt() == length) { "INTEGRITY_FAILED" }
            bytes
        } finally { dek?.fill(0) }
    }

    private fun openDek(item: IncomingShare): ByteArray? {
        val dekFile = File(directory(item.id), "dek")
        if (!dekFile.isFile) return null
        check(dekFile.length() in 60..256 && dekFile.canonicalFile.parentFile == directory(item.id).canonicalFile) { "INTEGRITY_FAILED" }
        return box.open(item.id + ":dek", dekFile.readBytes()).also { check(it.size == 32) { "INTEGRITY_FAILED" } }
    }

    private fun plainPart(item: IncomingShare, part: Int, dekKey: SecretKeySpec? = null): ByteArray {
        check(part in 0 until item.parts)
        val file = File(directory(item.id), part.toString())
        check(file.isFile && file.length() in 28..PART.toLong() + 28 && file.canonicalFile.parentFile == directory(item.id).canonicalFile) { "INTEGRITY_FAILED" }
        val raw = file.readBytes()
        val plain = if (dekKey != null) openWithDek(dekKey, item.id + ":" + part, raw) else box.open(item.id + ":" + part, raw)
        return plain.also { check(it.size <= PART) { "INTEGRITY_FAILED" } }
    }
    fun remove(id: String) = synchronized(lock) {
        val value = read(); check(uuid(id))
        save(value.copy(entries = value.entries.filterNot { it.id == id }))
        check(directory(id).deleteRecursively()) { "FILE_UNAVAILABLE" }
    }
    fun removeAccount(account: String) = synchronized(lock) { read().entries.filter { it.account == account }.forEach { remove(it.id) } }
    fun removeSent(items: List<IncomingShare>) = synchronized(lock) {
        val index = read()
        retire(index, index.entries.filter { it.account == null && it in items })
        Unit
    }
    private fun directory(id: String): File {
        check(uuid(id))
        val file = File(root, id); check(file.canonicalFile == File(root.canonicalFile, id)) { "FORBIDDEN" }
        check(file.mkdirs() || file.isDirectory); return file
    }
    private fun validate(item: IncomingShare) {
        check(uuid(item.id) && (item.batch == null || uuid(item.batch)) && item.name == safeName(item.name) && item.mime.length <= 128 && item.size in 0..MAX_FILE && item.parts in 0..100 && (item.digest.isEmpty() || transferHex(item.digest)) && (item.account == null || validAccount(item.account)) && (item.account == null) == (item.folder == null)) { "INTEGRITY_FAILED" }
    }
    companion object {
        const val PART = 1024 * 1024
        const val MAX_FILE = 100L * 1024 * 1024
        const val MAX_TOTAL = 200L * 1024 * 1024
        private val lock = Any()
        private var indexRevision = 0L
        private fun uuid(value: String) = runCatching { UUID.fromString(value).toString() == value }.getOrDefault(false)
        fun safeName(value: String) = value.replace(Regex("[\\\\/\\p{Cntrl}]"), "_").take(180).takeIf { it.isNotBlank() && it != "." && it != ".." } ?: "Shared file"
        private fun sealWithDek(key: SecretKeySpec, scope: String, bytes: ByteArray, length: Int): ByteArray {
            val cipher = Cipher.getInstance("AES/GCM/NoPadding").apply { init(Cipher.ENCRYPT_MODE, key); updateAAD(scope.toByteArray()) }
            return cipher.iv + cipher.doFinal(bytes, 0, length)
        }
        private fun openWithDek(key: SecretKeySpec, scope: String, bytes: ByteArray): ByteArray {
            check(bytes.size >= 28) { "INTEGRITY_FAILED" }
            val cipher = Cipher.getInstance("AES/GCM/NoPadding").apply {
                init(Cipher.DECRYPT_MODE, key, GCMParameterSpec(128, bytes.copyOfRange(0, 12)))
                updateAAD(scope.toByteArray())
            }
            return cipher.doFinal(bytes, 12, bytes.size - 12)
        }
    }
}
