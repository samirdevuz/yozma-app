package app.yozma

import androidx.compose.animation.Crossfade
import androidx.compose.animation.core.tween
import android.Manifest
import android.content.Intent
import android.net.Uri
import android.os.Build
import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.activity.result.contract.ActivityResultContracts
import androidx.activity.enableEdgeToEdge
import androidx.browser.customtabs.CustomTabsIntent
import app.yozma.core.LoginState
import app.yozma.ui.Actions
import app.yozma.ui.AppState
import app.yozma.ui.Library
import app.yozma.ui.Main
import app.yozma.core.HistoryItem
import android.content.ClipData
import android.content.ClipboardManager
import java.util.TimeZone
import app.yozma.ui.Onboarding
import app.yozma.ui.I18n
import app.yozma.ui.Step
import app.yozma.ui.t
import app.yozma.ui.CodeOutcome
import app.yozma.ui.FileStage

/** The consent text the voice dialog shows. Same as `VOICE_CONSENT_VERSION` in packages/shared/src/plans.ts. */
const val VOICE_CONSENT_VERSION = "2026-11-07"

/** Setup the first time, the home screen after that, and the end of every sign-in. */
class MainActivity : ComponentActivity(), Actions {
    private lateinit var state: AppState

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        // Yozma is always light, so the system icons stay dark even when the phone is in dark mode.
        val bars = androidx.activity.SystemBarStyle.light(android.graphics.Color.TRANSPARENT, android.graphics.Color.TRANSPARENT)
        enableEdgeToEdge(statusBarStyle = bars, navigationBarStyle = bars)
        I18n.init(this)
        I18n.syncCore(this)
        state = AppState(getSharedPreferences("app", MODE_PRIVATE), BuildConfigVersion.name(this))
        setContent {
            // Setup gives way to the app with a fade, not a cut.
            Crossfade(targetState = state.onboarded, animationSpec = tween(400), label = "onboarded") { onboarded ->
                if (onboarded) Main(state, this) else Onboarding(state, this)
            }
        }
        if (!handleLink(intent)) checkLogin()
        openScreen(intent)
        takeSharedAudio(intent)
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        handleLink(intent)
        openScreen(intent)
        takeSharedAudio(intent)
    }

    // ---- Files and voice messages ---------------------------------------------------------------

    private val pickAudio = registerForActivityResult(ActivityResultContracts.GetContent()) { uri -> uri?.let { transcribe(it) } }

    override fun pickAudioFile() {
        try {
            pickAudio.launch("audio/*")
        } catch (e: Exception) {
            Diag.log("Fayl tanlash ochilmadi: ${e.javaClass.simpleName}")
        }
    }

    /** A voice message or audio file shared from another app, such as Telegram, comes here. */
    private fun takeSharedAudio(intent: Intent?) {
        if (intent?.action != Intent.ACTION_SEND) return
        if (intent.type?.let { it.startsWith("audio/") || it == "application/ogg" } != true) return
        @Suppress("DEPRECATION")
        val uri = (if (Build.VERSION.SDK_INT >= 33) intent.getParcelableExtra(Intent.EXTRA_STREAM, Uri::class.java) else intent.getParcelableExtra(Intent.EXTRA_STREAM))
            ?: return
        // Handled once: turning the screen does not send it again.
        intent.action = null
        if (state.onboarded) state.tab = app.yozma.ui.Tab.FILES
        transcribe(uri)
    }

    /**
     * On a thread of its own: a long file takes minutes, and the other calls share one thread.
     * The core reads the file twice, first to find where to cut, then to send.
     */
    private fun transcribe(uri: Uri) {
        if (state.file is FileStage.Busy) return
        state.file = FileStage.Busy()
        val app = applicationContext
        val main = android.os.Handler(mainLooper)
        Thread({
            val listener = object : app.yozma.core.FileListener {
                override fun progress(stage: String, part: UInt, parts: UInt, seconds: ULong) {
                    main.post {
                        if (state.file is FileStage.Busy) state.file = FileStage.Busy(stage, part.toInt(), parts.toInt(), seconds.toLong())
                    }
                }
            }
            val outcome = runCatching { Core.get(app).transcribeFile(AudioFileReader(app, uri), listener) }
            main.post {
                state.file = when (val done = outcome.getOrNull()) {
                    is app.yozma.core.FileOutcome.Done -> FileStage.Done(done.text)
                    is app.yozma.core.FileOutcome.Failed -> FileStage.Failed(done.code, done.text, done.seconds.toLong(), done.left.toLong())
                    null -> FileStage.Failed("failed", "", 0, 0)
                }
                // The minutes left changed, or the plan did.
                if (state.signedIn) refreshAccount()
            }
        }, "yozma-file").start()
    }

    override fun cancelFile() {
        Thread({ runCatching { Core.get(applicationContext).cancelFile() } }, "yozma-file-stop").start()
    }

    // ---- History sync ---------------------------------------------------------------------------

    override fun loadHistorySync() {
        Core.run(this, { it.historySync() }) { result ->
            result.onSuccess {
                state.historySync = it
                state.syncProblem = null
            }.onFailure { state.historySync = null }
        }
    }

    /** One step at a time; the screen reads the state again after each. */
    private fun syncStep(work: (app.yozma.core.Yozma) -> Unit) {
        if (state.syncBusy) return
        state.syncBusy = true
        state.syncProblem = null
        Core.run(this, work) { result ->
            state.syncBusy = false
            result.onFailure { state.syncProblem = app.yozma.ui.syncProblem(it) }
            loadHistorySync()
        }
    }

    override fun turnOnHistorySync() = syncStep { core ->
        val turned = core.turnOnHistorySync()
        turned.recoveryCode?.let { code -> runOnUiThread { state.recoveryCode = code } }
    }

    override fun turnOffHistorySync() = syncStep { it.turnOffHistorySync() }

    override fun approveHistoryDevice(deviceId: String, code: String) = syncStep { it.approveHistoryDevice(deviceId, code) }

    override fun recoverHistory(code: String) = syncStep { it.recoverHistory(code) }

    override fun newRecoveryCode() = syncStep { core ->
        val code = core.newHistoryRecoveryCode()
        runOnUiThread { state.recoveryCode = code }
    }

    override fun startHistoryOver() = syncStep { it.startHistoryOver() }

    override fun shareText(text: String) {
        val send = Intent(Intent.ACTION_SEND).apply {
            type = "text/plain"
            putExtra(Intent.EXTRA_TEXT, text)
        }
        try {
            startActivity(Intent.createChooser(send, t("files.share")))
        } catch (e: Exception) {
            Diag.log("Matnni ulashib bo'lmadi: ${e.javaClass.simpleName}")
            copy(text)
        }
    }

    /**
     * Test builds only: `adb shell am start -n app.yozma/.MainActivity --es screen notes` opens a
     * screen without touching the phone, for screenshots (MIUI refuses adb taps). Values: a tab
     * name, "settings", or an onboarding step such as "step:TRY".
     */
    private fun openScreen(intent: Intent?) {
        if (applicationInfo.flags and android.content.pm.ApplicationInfo.FLAG_DEBUGGABLE == 0) return
        val screen = intent?.getStringExtra("screen") ?: return
        state.settingsOpen = screen == "settings"
        state.editingNote = null
        state.creatingNote = false
        when {
            screen.startsWith("step:") -> runCatching { Step.valueOf(screen.removePrefix("step:")) }.getOrNull()?.let {
                state.detour(it)
            }
            else -> {
                state.finishOnboarding()
                app.yozma.ui.Tab.entries.firstOrNull { it.name.equals(screen, ignoreCase = true) }?.let { state.tab = it }
            }
        }
    }

    override fun onStop() {
        // Android may end the app once it is out of sight: whatever is open in an editor is kept first.
        state.onLeave?.invoke()
        super.onStop()
    }

    override fun onResume() {
        super.onResume()
        state.bubbleOn = BubbleService.instance != null
        // On, then gone without being turned off (Android ended it): back on while the app is in front.
        if (!state.bubbleOn && state.onboarded && Prefs(this).wanted && Permissions.essentials(this)) startBubble()
        state.tick++
        advance()
        reload()
        syncLibrary()
        // The words said since, on the bubble or elsewhere, show on the home screen at once.
        if (state.signedIn) {
            refreshAccount()
            loadInvite(autoOpen = true)
        }
        Core.run(this, { Updates.check(this) }) { result -> result.onSuccess { state.update = it } }
    }

    /** The dictionary, snippets, notes and settings in step with the account; the screens read again if anything came. */
    private fun syncLibrary() {
        Core.run(this, { it.syncLibrary() }) { result ->
            result.onSuccess { pulled -> if (pulled > 0u) reload() }
                .onFailure { Diag.log("Kutubxona sinxronlanmadi: ${it.javaClass.simpleName}") }
        }
    }

    private val askPermission = registerForActivityResult(ActivityResultContracts.RequestPermission()) {
        state.tick++
        advance()
    }

    /** Moves past every step Android has already granted, the way the person would have. */
    private fun advance() {
        if (state.onboarded) return
        val next = when (state.step) {
            Step.SIGN_IN -> if (state.signedIn) afterSignIn() else null
            Step.MICROPHONE -> if (Permissions.microphone(this)) Step.OVERLAY else null
            Step.OVERLAY -> if (Permissions.overlay(this)) Step.DISCLOSURE else null
            // Running, not only switched on: a service Android will not start does nothing.
            Step.DISCLOSURE, Step.GUIDE -> if (Permissions.accessibility(this) && YozmaAccessibilityService.instance != null) Step.BATTERY else null
            Step.BATTERY -> if (Permissions.battery(this)) Step.TRY else null
            else -> null
        } ?: return
        goTo(next)
        advance()
    }

    /**
     * One who went through the setup on a phone before, under this account, goes through only the
     * permissions this phone still lacks: the languages come with the account, and the steps that
     * are already granted pass by themselves.
     */
    private fun afterSignIn(): Step {
        if (state.account?.onboardedPhone != true) return Step.LANGUAGES
        Diag.log("Sozlash boshqa telefonda qilingan")
        state.markEverOnboarded()
        return Step.MICROPHONE
    }

    // ---- Actions -----------------------------------------------------------------------------

    override fun goTo(step: Step) {
        // After setup, a step is a detour from home: back home once the thing it asked for is done.
        if (state.everOnboarded() && (step == Step.TRY || step == Step.BATTERY && Permissions.essentials(this))) {
            state.finishOnboarding()
            state.tick++
            return
        }
        if (state.onboarded) state.detour(step) else state.go(step)
        advance()
    }

    override fun signIn(provider: String) {
        state.loginMessage = null
        Core.run(this, { core ->
            val url = core.beginLogin(provider, I18n.lang.code)
            // Kept on disk: Android may end this app while the browser is open.
            core.pendingLogin()?.let { loginPrefs().edit().putString(PENDING, it).commit() }
            url
        }) { result ->
            result.onSuccess { url ->
                Diag.log("Kirish boshlandi: $provider")
                CustomTabsIntent.Builder().setShowTitle(true).build().launchUrl(this, Uri.parse(url))
            }.onFailure {
                Diag.log("Kirish boshlanmadi: ${it.javaClass.simpleName}")
                state.loginMessage = t("signin.failedStart")
            }
        }
    }

    override fun requestMicrophone() {
        if (!Permissions.microphone(this)) {
            if (shouldShowRequestPermissionRationale(Manifest.permission.RECORD_AUDIO) || !asked(Manifest.permission.RECORD_AUDIO)) {
                markAsked(Manifest.permission.RECORD_AUDIO)
                askPermission.launch(Manifest.permission.RECORD_AUDIO)
            } else {
                // Refused for good: only the app's own settings page can change it now.
                openAppDetails()
            }
        }
    }

    override fun requestNotifications() {
        if (Build.VERSION.SDK_INT >= 33 && !Permissions.notifications(this)) {
            askPermission.launch(Manifest.permission.POST_NOTIFICATIONS)
        }
    }

    override fun openOverlaySettings() = open(Permissions.overlaySettings(this))

    override fun openAccessibilitySettings() = open(Permissions.accessibilitySettings())

    override fun openAppDetails() = open(Permissions.appDetails(this))

    override fun openAutostart() = open(Permissions.autostartSettings(this))

    override fun openBatterySettings() {
        if (Permissions.battery(this)) goTo(Step.TRY) else open(Permissions.batterySettings(this))
    }

    override fun openUrl(url: String) {
        CustomTabsIntent.Builder().build().launchUrl(this, Uri.parse(url))
    }

    override fun saveLanguages(languages: List<String>, cyrillic: Boolean, apostrophe: String) {
        Core.run(this, { core ->
            core.setLanguages(languages)
            core.setScript(cyrillic)
            core.setApostrophe(apostrophe)
        }) { result ->
            result.onFailure { Diag.log("Tillar saqlanmadi: ${it.javaClass.simpleName}") }
            if (state.onboarded) reload() else goTo(Step.MICROPHONE)
        }
    }

    override fun setStyle(style: String) {
        Core.run(this, { core -> core.setStyle(style) }) { result ->
            result.onFailure { Diag.log("Uslub saqlanmadi: ${it.javaClass.simpleName}") }
            reload()
        }
    }

    override fun setOwnStyle(text: String) {
        Core.run(this, { core -> core.setOwnStyle(text) }) { result ->
            result.onFailure { Diag.log("Öz uslub saqlanmadi: ${it.javaClass.simpleName}") }
            reload()
        }
    }

    override fun startBubble() {
        if (!Permissions.overlay(this)) return
        // Started from here, while this screen is in front: that is what lets the service hold
        // the microphone later, when another app is in front.
        startForegroundService(Intent(this, BubbleService::class.java))
        state.bubbleOn = true
    }

    override fun stopBubble() {
        startService(Intent(this, BubbleService::class.java).setAction(BubbleService.ACTION_STOP))
        state.bubbleOn = false
    }

    override fun finishSetup() {
        state.markEverOnboarded()
        state.finishOnboarding()
        // Agreement is recorded only now, as on the desktop: one who stops halfway has agreed to nothing.
        Core.run(this, { it.recordConsent(LEGAL_VERSION) }) { result ->
            result.onFailure { Diag.log("Rozilik yozilmadi: ${it.javaClass.simpleName}") }
        }
        // The account hears of it, so that another phone skips all but the permissions.
        state.account?.id?.let { id -> Core.run(this, { it.markOnboarded(id) }) {} }
        refreshAccount()
        state.justOnboarded = true
        if (state.signedIn) loadInvite(autoOpen = false)
    }

    override fun signOut() {
        state.invite = null
        state.inviteOpen = false
        Core.run(this, { it.signOut() }) {
            state.signedIn = false
            state.account = null
        }
    }

    override fun openDiagnostics() {
        startActivity(Intent(this, DiagnosticsActivity::class.java))
    }

    override fun setVoiceDonation(granted: Boolean) {
        Core.run(this, { it.setVoiceDonation(granted, VOICE_CONSENT_VERSION) }) { result ->
            result.onFailure {
                Diag.log("Ovoz roziligi saqlanmadi: ${it.javaClass.simpleName}")
                android.widget.Toast.makeText(this, t("donate.failed"), android.widget.Toast.LENGTH_SHORT).show()
            }
            reload()
        }
    }

    // ---- The tabs and settings ----------------------------------------------------------------

    override fun reload() {
        val offset = TimeZone.getDefault().getOffset(System.currentTimeMillis()) / 60_000
        Core.run(this, { core ->
            Library.Snapshot(
                history = core.history(200u),
                terms = core.dictionary(),
                snippets = core.snippets(),
                notes = core.notes(),
                insights = runCatching { core.insights(offset) }.getOrNull(),
                settings = core.settings(),
                retention = core.retention(),
            )
        }) { result ->
            result.onSuccess { snapshot ->
                state.library.take(snapshot)
                // Earlier test builds kept Uzbek and Russian together; put them back on the desktop's values.
                val languages = snapshot.settings.languages
                if (languages != app.yozma.ui.speechLanguages(false) && languages != app.yozma.ui.speechLanguages(true)) {
                    val russian = languages.firstOrNull()?.startsWith("ru") == true
                    // Read again only after it worked: a failure here must not turn into an endless loop.
                    Core.run(this, { it.setLanguages(app.yozma.ui.speechLanguages(russian)) }) { fixed -> fixed.onSuccess { reload() } }
                }
            }.onFailure { Diag.log("Ma'lumotlar o'qilmadi: ${it.javaClass.simpleName}") }
        }
    }

    /** Runs a change on the database, then shows the result: `done` on success, a reason otherwise. */
    private fun change(done: String?, work: (app.yozma.core.Yozma) -> Unit) {
        Core.run(this, work) { result ->
            state.toast = result.fold(onSuccess = { done }, onFailure = {
                Diag.log("O'zgarish saqlanmadi: ${it.javaClass.simpleName}")
                when (it) {
                    is app.yozma.core.MobileException.Invalid -> t("toast.invalid")
                    is app.yozma.core.MobileException.DictionaryFull -> t("dict.full", state.account?.dictionaryWords?.toString() ?: "")
                    else -> t("toast.failed")
                }
            })
            reload()
        }
    }

    override fun copy(text: String) {
        getSystemService(ClipboardManager::class.java).setPrimaryClip(ClipData.newPlainText("Yozma", text))
        state.toast = t("toast.copied")
    }

    override fun report(item: HistoryItem, expected: String) {
        val text = item.text ?: return
        if (expected.isBlank() || expected == text) return
        change(t("toast.reported")) { it.report(text, expected, state.version) }
    }

    override fun deleteHistoryItem(id: String) = change(null) { it.deleteHistoryItem(id) }

    override fun clearHistory() = change(t("toast.cleared")) { it.clearHistory() }

    override fun setRetention(retention: String) = change(null) { it.setRetention(retention) }

    override fun addTerm(term: String, soundsLike: String) =
        change(t("toast.termAdded")) { it.addTerm(term, soundsLike.split(',').map(String::trim).filter(String::isNotEmpty)) }

    override fun deleteTerm(term: String) = change(null) { it.deleteTerm(term) }

    override fun saveSnippet(id: Long?, trigger: String, body: String) = change(t("toast.saved")) { it.saveSnippet(id, trigger, body) }

    override fun deleteSnippet(id: Long) = change(null) { it.deleteSnippet(id) }

    override fun saveNote(id: Long?, body: String, onSaved: (Long) -> Unit) {
        Core.run(this, { it.saveNote(id, body) }) { result ->
            result.onSuccess {
                onSaved(it)
                reload()
            }.onFailure {
                Diag.log("Eslatma saqlanmadi: ${it.javaClass.simpleName}")
                state.toast = t("toast.failed")
            }
        }
    }

    override fun deleteNote(id: Long) = change(null) { it.deleteNote(id) }

    override fun deleteAccount() {
        Core.run(this, { it.deleteAccount() }) { result ->
            result.onSuccess {
                state.signedIn = false
                state.account = null
                state.settingsOpen = false
                state.toast = t("toast.accountDeleted")
                reload()
            }.onFailure {
                Diag.log("Akkaunt o'chirilmadi: ${it.javaClass.simpleName}")
                state.toast = t("toast.deleteFailed")
            }
        }
    }

    // ---- Sign-in -----------------------------------------------------------------------------

    /** Returns whether the intent was a sign-in link. */
    private fun handleLink(intent: Intent?): Boolean {
        val data = intent?.data ?: return false
        if (data.scheme != "yozma" || data.host != "auth") return false
        // Handled once: a recreated screen must not replay a spent code.
        setIntent(Intent(this, MainActivity::class.java))
        val link = data.toString()
        val kept = loginPrefs().getString(PENDING, null)
        state.loginMessage = t("signin.progress")
        Core.run(this, { core ->
            if (core.pendingLogin() == null && kept != null) {
                Diag.log("Kirish diskdan tiklandi: ${core.restoreLogin(kept)}")
            }
            core.completeLogin(link)
            core.account()
        }) { result ->
            loginPrefs().edit().remove(PENDING).apply()
            result.onSuccess {
                Diag.log("Kirildi")
                state.loginMessage = null
                state.signedIn = true
                state.account = it
                advance()
                syncLibrary()
            }.onFailure {
                Diag.log("Kirish tugamadi: ${it.javaClass.simpleName}")
                state.loginMessage = when (it) {
                    is app.yozma.core.MobileException.Cancelled -> t("signin.cancelled")
                    is app.yozma.core.MobileException.Offline -> t("signin.offline")
                    else -> t("signin.failed")
                }
            }
        }
        return true
    }

    private fun checkLogin() {
        Core.run(this, { core -> core.isSignedIn() to core.checkLogin() }) { result ->
            result.onSuccess { (kept, login) ->
                Diag.log("Saqlangan kirish: ${if (kept) "bor" else "yo'q"}, server: ${login.javaClass.simpleName}")
                when (login) {
                    is LoginState.SignedIn -> {
                        state.signedIn = true
                        state.account = login.account
                        // A setup finished here before the backend could be told, or on an older copy.
                        val doneHere = state.onboarded || state.everOnboarded()
                        if (doneHere && !login.account.onboardedPhone) {
                            Core.run(this, { it.settleOnboarding(login.account, true) }) {}
                        }
                        loadInvite(autoOpen = true)
                    }
                    is LoginState.SignedOut -> state.signedIn = false
                    // No answer is not a sign-out: the kept login stays until the backend refuses it.
                    is LoginState.Unknown -> state.signedIn = kept
                }
                advance()
            }
        }
    }

    private fun refreshAccount() {
        Core.run(this, { it.account() }) { result -> result.onSuccess { state.account = it } }
    }

    /**
     * The invite link and what it has earned. Once set up and signed in, the invite phrase joins the
     * snippets, and the invite screen opens by itself on the first visit and then at most once a week,
     * on the home screen only, and not straight after setup.
     */
    private fun loadInvite(autoOpen: Boolean) {
        Core.run(this, { core ->
            val info = core.invite()
            val added = state.onboarded && runCatching { Invites.ensureSnippet(this, core, info) }.getOrDefault(false)
            info to added
        }) { result ->
            result.onSuccess { (info, added) ->
                if (!state.signedIn) return@onSuccess
                state.invite = info.takeIf { it.enabled }
                if (!info.enabled) state.inviteOpen = false
                if (added) reload()
                val home = !state.settingsOpen && state.editingNote == null && !state.creatingNote
                val now = System.currentTimeMillis()
                if (autoOpen && state.onboarded && !state.justOnboarded && home && Invites.due(info, Invites.lastShown(this), now)) {
                    Invites.rememberShown(this, now)
                    state.inviteOpen = true
                }
            }.onFailure { Diag.log("Taklif ma'lumoti olinmadi: ${it.javaClass.simpleName}") }
        }
    }

    override fun openInvite() {
        state.inviteOpen = true
        loadInvite(autoOpen = false)
    }

    override fun shareInvite(link: String) {
        val send = Intent(Intent.ACTION_SEND).apply {
            type = "text/plain"
            putExtra(Intent.EXTRA_TEXT, t("invite.shareText", link))
        }
        try {
            startActivity(Intent.createChooser(send, t("invite.share")))
        } catch (e: Exception) {
            Diag.log("Ulashib bo'lmadi: ${e.javaClass.simpleName}")
            copy(link)
        }
    }

    override fun enterInviteCode(code: String, done: (CodeOutcome) -> Unit) {
        Core.run(this, { it.enterInviteCode(code) }) { result ->
            result.onSuccess { info ->
                state.invite = info.takeIf { it.enabled }
                done(CodeOutcome.DONE)
            }.onFailure {
                done(if (it is app.yozma.core.MobileException.Invalid) CodeOutcome.INVALID else CodeOutcome.PROBLEM)
            }
        }
    }

    // ---- Small helpers -----------------------------------------------------------------------

    private fun open(intent: Intent) {
        try {
            startActivity(intent)
        } catch (e: Exception) {
            // Some phones lack a page; the app's own details page always exists.
            Diag.log("Sozlama ochilmadi: ${e.javaClass.simpleName}")
            startActivity(Permissions.appDetails(this))
        }
    }

    private fun loginPrefs() = getSharedPreferences("login", MODE_PRIVATE)

    private fun asked(permission: String) = getSharedPreferences("app", MODE_PRIVATE).getBoolean("asked:$permission", false)

    private fun markAsked(permission: String) = getSharedPreferences("app", MODE_PRIVATE).edit().putBoolean("asked:$permission", true).apply()

    companion object {
        private const val PENDING = "pending"

        /** Must match LEGAL_VERSION in packages/shared/src/plans.ts. */
        const val LEGAL_VERSION = "2026-12-16"
    }
}
