package net.dmsg.android.core

import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.asStateFlow
import net.dmsg.android.platform.NativePasskeys
import net.dmsg.core.*

data class AuthenticationCompletion(val operation: PasskeyOperation, val approval: String? = null)

data class AuthenticationState(
    val working: Boolean = false,
    val canContinue: Boolean = false,
    val canResetSessions: Boolean = false,
    val error: String? = null,
)

/** Retains the exact credential proof for a bounded retry, in memory only. */
class AuthenticationCoordinator(private val provider: NativePasskeys) {
    private data class Attempt(val start: PasskeyStart, val proof: NativePasskeyResponse, val generation: ULong)
    private val lock = Any()
    private var attempt: Attempt? = null
    private var limitedCredential: ByteArray? = null
    private var limitedOperation: PasskeyOperation? = null
    private var generation = 0L
    private val mutable = MutableStateFlow(AuthenticationState())
    val state = mutable.asStateFlow()

    private fun wipe(proof: NativePasskeyResponse) {
        proof.clientDataJson.fill(0)
        proof.authenticatorData.fill(0)
        proof.signature.fill(0)
    }

    private fun copyProof(proof: NativePasskeyResponse) = NativePasskeyResponse(
        proof.credentialId.copyOf(),
        proof.clientDataJson.copyOf(),
        proof.authenticatorData.copyOf(),
        proof.signature.copyOf(),
    )

    private fun clearAttemptLocked() {
        attempt?.let { wipe(it.proof) }
        attempt = null
    }

    fun cancel() {
        provider.cancel()
        synchronized(lock) {
            generation++
            clearAttemptLocked()
            limitedCredential?.fill(0)
            limitedCredential = null
            limitedOperation = null
        }
        mutable.value = AuthenticationState()
    }

    suspend fun authenticate(core: MobileEngine, operation: PasskeyOperation, credential: ByteArray? = null, resume: Boolean = false): AuthenticationCompletion {
        val epoch = synchronized(lock) {
            check(!mutable.value.working) { "PRESENCE_BUSY" }
            mutable.value = mutable.value.copy(working = true, error = null)
            generation
        }
        try {
            if (!resume) {
                synchronized(lock) { clearAttemptLocked() }
                val signingHistory = provider.signingCertificateHistory()
                val start = core.beginAndroidPasskey(operation, credential, signingHistory.last())
                val proof = provider.authenticate(start, signingHistory)
                val accepted = synchronized(lock) {
                    if (generation != epoch) false
                    else {
                        attempt = Attempt(start, proof, core.controlGeneration())
                        true
                    }
                }
                if (!accepted) {
                    wipe(proof)
                    throw MobileException.Failure("CANCELLED")
                }
            }
            val current = synchronized(lock) {
                if (generation != epoch) null else attempt?.let { it to copyProof(it.proof) }
            } ?: throw MobileException.Failure("EXPIRED")
            val (retained, proofCopy) = current
            try {
                if (retained.generation != core.controlGeneration() || retained.start.deadlineMs <= System.currentTimeMillis().toULong()) {
                    cancel(); core.cancelLogin(); throw MobileException.Failure("EXPIRED")
                }
                val approval = if (retained.start.operation == PasskeyOperation.BIND || retained.start.operation == PasskeyOperation.BIND_EXISTING)
                    core.completePasskeyBinding(retained.start.state, proofCopy).decode().objectValue().required("id")
                else { core.completePasskey(retained.start.state, proofCopy); null }
                val completed = retained.start.operation
                synchronized(lock) { clearAttemptLocked() }
                mutable.value = AuthenticationState()
                return AuthenticationCompletion(completed, approval)
            } finally { wipe(proofCopy) }
        } catch (cancelled: CancellationException) {
            cancel(); core.cancelLogin(); throw cancelled
        } catch (error: Throwable) {
            val code = (error as? MobileException.Failure)?.code ?: "PASSKEY_FAILED"
            val nextState = synchronized(lock) {
                if (generation != epoch) {
                    AuthenticationState()
                } else {
                    if (code == "SESSION_LIMIT_EXCEEDED" && operation in listOf(PasskeyOperation.LOGIN, PasskeyOperation.BIND_EXISTING)) {
                        limitedCredential?.fill(0)
                        limitedCredential = attempt?.proof?.credentialId?.copyOf()
                        limitedOperation = operation
                    }
                    val retryable = code in setOf("UNAVAILABLE", "EXECUTION_UNKNOWN", "OPERATION_FAILED", "PRESENCE_UNAVAILABLE", "KEYCHAIN_UNAVAILABLE")
                    val keep = attempt?.let { retryable && it.start.operation !in listOf(PasskeyOperation.LOGOUT_ALL, PasskeyOperation.RESET_SESSIONS) && it.start.deadlineMs > System.currentTimeMillis().toULong() } == true
                    if (!keep) clearAttemptLocked()
                    AuthenticationState(canContinue = keep, canResetSessions = limitedCredential != null, error = code)
                }
            }
            mutable.value = nextState
            throw error
        } finally { mutable.value = mutable.value.copy(working = false) }
    }

    fun retryOperation(): PasskeyOperation? = synchronized(lock) { attempt?.start?.operation }
    fun capacityRecovery(): Pair<ByteArray, PasskeyOperation>? = synchronized(lock) { limitedCredential?.let { id -> limitedOperation?.let { id.copyOf() to it } } }
}
