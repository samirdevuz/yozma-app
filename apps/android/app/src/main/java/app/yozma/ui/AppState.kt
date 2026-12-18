package app.yozma.ui

import android.content.SharedPreferences
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import app.yozma.core.AccountInfo
import app.yozma.core.InviteInfo

/** What the screens show, kept by the activity and changed only on the main thread. */
class AppState(private val prefs: SharedPreferences, val version: String) {
    var step by mutableStateOf(prefs.getString(STEP, null)?.let { runCatching { Step.valueOf(it) }.getOrNull() } ?: Step.WELCOME)
        private set
    var onboarded by mutableStateOf(prefs.getBoolean(ONBOARDED, false))
        private set
    var signedIn by mutableStateOf(false)
    var account by mutableStateOf<AccountInfo?>(null)
    var loginMessage by mutableStateOf<String?>(null)
    var bubbleOn by mutableStateOf(false)
    var tab by mutableStateOf(Tab.HOME)
    var settingsOpen by mutableStateOf(false)
    /** This account's invite link and what inviting has earned; null while off or unknown. */
    var invite by mutableStateOf<InviteInfo?>(null)
    var inviteOpen by mutableStateOf(false)
    /** Setup ended in this run: the invite screen waits for the next visit, as on the desktop. */
    var justOnboarded = false
    /** The note open in the editor; a new one has id null. */
    var editingNote by mutableStateOf<app.yozma.core.NoteItem?>(null)
    var creatingNote by mutableStateOf(false)
    /** A short line at the bottom of the screen after an action, cleared by the next one. */
    var toast by mutableStateOf<String?>(null)
    /** The history sync for the settings: null until read, or when signed out. */
    var historySync by mutableStateOf<app.yozma.core.HistorySyncInfo?>(null)
    /** Shown once, right after the account's first device made the key or a new code was made. */
    var recoveryCode by mutableStateOf<String?>(null)
    var syncProblem by mutableStateOf<String?>(null)
    var syncBusy by mutableStateOf(false)
    /** The file or voice message being turned into text, or how that ended. */
    var file by mutableStateOf<FileStage>(FileStage.Idle)
    /** A newer version on the site, for copies installed from it. */
    var update by mutableStateOf<app.yozma.Updates.Available?>(null)
    val library = Library()
    /** Run when the app leaves the screen, by whatever has unsaved work open. */
    var onLeave: (() -> Unit)? = null

    /** Bumped whenever the app comes back to the front, so permission checks run again. */
    var tick by mutableIntStateOf(0)

    fun go(next: Step) {
        step = next
        prefs.edit().putString(STEP, next.name).apply()
    }

    /** From the home screen, a step is a detour that ends back home. */
    fun detour(next: Step) {
        onboarded = false
        go(next)
    }

    fun finishOnboarding() {
        onboarded = true
        prefs.edit().putBoolean(ONBOARDED, true).apply()
    }

    fun everOnboarded() = prefs.getBoolean(EVER, false)

    fun markEverOnboarded() = prefs.edit().putBoolean(EVER, true).apply()

    companion object {
        private const val STEP = "step"
        private const val ONBOARDED = "onboarded"
        private const val EVER = "ever_onboarded"
    }
}

/** Where a file is on its way to text. */
sealed class FileStage {
    data object Idle : FileStage()

    /** `stage` is reading, with seconds read, or sending, with the part out of how many. */
    data class Busy(val stage: String = "reading", val part: Int = 0, val parts: Int = 0, val seconds: Long = 0) : FileStage()

    data class Done(val text: String) : FileStage()

    /** The codes are the core's: plan, quota, too_long, unsupported, broken, empty, cancelled, offline, signed_out, busy, failed. */
    data class Failed(val code: String, val text: String, val seconds: Long, val left: Long) : FileStage()
}
