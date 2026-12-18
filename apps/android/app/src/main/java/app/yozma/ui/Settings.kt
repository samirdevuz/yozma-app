package app.yozma.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.systemBarsPadding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.OutlinedTextFieldDefaults
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp

@Composable
private fun Group(title: String, content: @Composable () -> Unit) {
    Text(title.uppercase(), style = Yozma.Overline, modifier = Modifier.padding(start = 6.dp, top = 22.dp, bottom = 8.dp))
    CardBox(padding = 16.dp) { content() }
}

@Composable
private fun Options(options: List<Pair<String, String>>, chosen: String, onChoose: (String) -> Unit) {
    Row(
        Modifier
            .fillMaxWidth()
            .padding(vertical = 8.dp)
            .clip(RoundedCornerShape(50))
            .background(Yozma.Backdrop)
            .padding(3.dp),
    ) {
        options.forEach { (value, label) ->
            val selected = value == chosen
            Box(
                Modifier
                    .weight(1f)
                    .clip(RoundedCornerShape(50))
                    .background(if (selected) Yozma.Green else Color.Transparent)
                    .clickable { onChoose(value) }
                    .padding(vertical = 10.dp),
                contentAlignment = Alignment.Center,
            ) {
                Text(label, style = Yozma.Small.copy(color = if (selected) Yozma.Cream else Yozma.Ink))
            }
        }
    }
}

@Composable
private fun Link(text: String, color: Color = Yozma.Green, onClick: () -> Unit) {
    Row(
        Modifier.fillMaxWidth().clip(RoundedCornerShape(10.dp)).clickable(onClick = onClick).padding(vertical = 12.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Text(text, style = Yozma.Label.copy(color = color, fontSize = 15.sp), modifier = Modifier.weight(1f))
        Text("›", style = Yozma.Label.copy(color = Yozma.Faint, fontSize = 20.sp))
    }
}

@Composable
fun Settings(state: AppState, actions: Actions) {
    val settings = state.library.settings
    var confirmClear by remember { mutableStateOf(false) }
    var confirmDelete by remember { mutableStateOf(false) }
    var askDonate by remember { mutableStateOf(false) }

    Column(
        Modifier
            .fillMaxSize()
            .background(Yozma.Backdrop)
            .systemBarsPadding(),
    ) {
      TopBar(t("settings.title"), onBack = { state.settingsOpen = false })
      Column(
        Modifier
            .verticalScroll(rememberScrollState())
            .padding(horizontal = 16.dp)
            .padding(bottom = 12.dp),
      ) {

        Group(t("settings.account")) {
            val account = state.account
            if (state.signedIn && account != null) {
                Row(Modifier.padding(vertical = 10.dp), verticalAlignment = Alignment.CenterVertically) {
                    val name = account.displayName ?: account.email ?: "?"
                    Box(Modifier.size(44.dp).clip(CircleShape).background(Yozma.Green), contentAlignment = Alignment.Center) {
                        Text(initials(name), style = Yozma.Label.copy(color = Yozma.Cream))
                    }
                    Spacer(Modifier.size(12.dp))
                    Column {
                        Text(name, style = Yozma.Label)
                        Text(t("settings.plan", planName(account.plan)), style = Yozma.Small)
                    }
                }
                Link(t("settings.plans")) { actions.openUrl("https://yozma.app/#pricing") }
                if (state.invite != null) Link(t("invite.nav")) { actions.openInvite() }
                Link(t("settings.signOut")) { actions.signOut() }
                Link(t("settings.deleteAccount"), Yozma.Muted) { confirmDelete = true }
            } else {
                Link(t("signin.title")) { actions.goTo(Step.SIGN_IN) }
            }
        }

        Group(t("settings.interface")) {
            Spacer(Modifier.height(8.dp))
            LanguagePicker()
            Spacer(Modifier.height(8.dp))
        }

        Group(t("settings.button")) {
            Toggle(t("settings.bubble"), state.bubbleOn) { on -> if (on) actions.startBubble() else actions.stopBubble() }
            Text(t("settings.hold"), style = Yozma.Small, modifier = Modifier.padding(bottom = 8.dp))
        }

        if (settings != null) {
            Group(t("speech.label")) {
                val languages = settings.languages
                Dropdown(speechChoiceLabels(), speechChoiceOf(languages)) {
                    actions.saveLanguages(SPEECH_CHOICES[it], settings.cyrillic, settings.apostrophe)
                }
                Text(t("settings.script"), style = Yozma.Small, modifier = Modifier.padding(top = 8.dp))
                Options(listOf("latin" to t("lang.latin"), "cyrillic" to t("lang.cyrillic")), if (settings.cyrillic) "cyrillic" else "latin") {
                    actions.saveLanguages(languages, it == "cyrillic", settings.apostrophe)
                }
                if (!settings.cyrillic) {
                    Text(t("settings.apostrophe"), style = Yozma.Small)
                    Options(listOf("new" to "ö ğ ş ç", "official" to "oʻ gʻ sh ch", "ascii" to "o' g' sh ch"), settings.apostrophe) {
                        actions.saveLanguages(languages, false, it)
                    }
                }
            }
        }

        if (settings != null) {
            Group(t("settings.style")) {
                // Plus and Pro only: on Free the text stays Formal, as the engine keeps it.
                val locked = state.account?.plan?.let { it == "free" } ?: false
                val chosen = if (locked) "formal" else styleRule(settings.style)
                Text(t("settings.styleHint"), style = Yozma.Small, modifier = Modifier.padding(top = 8.dp))
                Options(
                    listOf(
                        "formal" to t("style.formal"),
                        "casual" to t("style.casual"),
                        "very_casual" to t("style.veryCasual"),
                        "own" to t("style.own"),
                    ),
                    chosen,
                ) { if (locked) actions.openUrl("https://yozma.app/#pricing") else actions.setStyle(it) }
                if (chosen == "own") {
                    OwnStyle(settings.styleOwn, actions)
                } else {
                    Text(styled(t("style.sample"), chosen), style = Yozma.Small.copy(color = Yozma.Ink), modifier = Modifier.padding(bottom = 8.dp))
                }
                if (locked) {
                    Text(t("settings.styleLocked"), style = Yozma.Small)
                    Link(t("settings.plans")) { actions.openUrl("https://yozma.app/#pricing") }
                }
            }
        }

        if (settings != null && state.signedIn) {
            Group(t("donate.section")) {
                val open = state.account?.voiceDonationEnabled != false
                Toggle(t("settings.donateVoice"), settings.donateVoice) { on -> if (on) askDonate = true else actions.setVoiceDonation(false) }
                Text(t(if (open || settings.donateVoice) "settings.donateVoiceHint" else "settings.donateVoiceClosed"), style = Yozma.Small, modifier = Modifier.padding(bottom = 8.dp))
            }
        }

        Group(t("settings.privacy")) {
            Text(t("settings.retention"), style = Yozma.Small, modifier = Modifier.padding(top = 8.dp))
            Options(
                listOf("never" to t("retention.never"), "day" to t("retention.day"), "month" to t("retention.month"), "forever" to t("retention.forever")),
                state.library.retention,
            ) { actions.setRetention(it) }
            Text(t("settings.local"), style = Yozma.Small, modifier = Modifier.padding(bottom = 8.dp))
            Link(t("settings.clear"), Yozma.Muted) { confirmClear = true }
            if (state.historySync?.state == "on") Text(t("settings.clearSynced"), style = Yozma.Small, modifier = Modifier.padding(bottom = 8.dp))
        }

        if (state.signedIn) HistorySyncGroup(state, actions)

        Group(t("settings.help")) {
            Link(t("link.privacy")) { actions.openUrl(PRIVACY) }
            Link(t("link.terms")) { actions.openUrl(TERMS) }
            Link(t("settings.log")) { actions.openDiagnostics() }
        }

        Spacer(Modifier.height(20.dp))
        Text(t("settings.version", state.version), style = Yozma.Small.copy(color = Yozma.Faint), modifier = Modifier.padding(start = 6.dp))
        Spacer(Modifier.height(24.dp))
      }
    }

    if (confirmClear) {
        Confirm(t("confirm.clear.title"), t("confirm.clear.body"), t("confirm.clear.action"), { confirmClear = false }) {
            actions.clearHistory()
            confirmClear = false
        }
    }
    if (askDonate) {
        Confirm(
            t("donate.title"),
            listOf("donate.what", "donate.why", "donate.where", "donate.phone", "donate.control").joinToString("\n\n") { t(it) },
            t("donate.agree"),
            { askDonate = false },
        ) {
            actions.setVoiceDonation(true)
            askDonate = false
        }
    }
    if (confirmDelete) {
        Confirm(
            t("confirm.delete.title"),
            t("confirm.delete.body"),
            t("common.delete"),
            { confirmDelete = false },
        ) {
            actions.deleteAccount()
            confirmDelete = false
        }
    }
}

@Composable
private fun Confirm(title: String, body: String, action: String, onDismiss: () -> Unit, onConfirm: () -> Unit) {
    AlertDialog(
        onDismissRequest = onDismiss,
        containerColor = Yozma.Paper,
        title = { Text(title, style = Yozma.Heading) },
        text = { Text(body, style = Yozma.Body) },
        confirmButton = { Text(action, style = Yozma.Label.copy(color = Yozma.Green), modifier = Modifier.clickable(onClick = onConfirm).padding(12.dp)) },
        dismissButton = { Text(t("common.cancel"), style = Yozma.Label.copy(color = Yozma.Muted), modifier = Modifier.clickable(onClick = onDismiss).padding(12.dp)) },
    )
}

private fun initials(name: String) = name.split(' ').filter { it.isNotBlank() }.take(2).joinToString("") { it.take(1).uppercase() }.ifEmpty { "?" }

/** "Official" rewrote words through a model and is gone; a choice left from it reads as Formal. */
fun styleRule(value: String): String = if (value == "casual" || value == "very_casual" || value == "own") value else "formal"

/** How long a description of one's own style may be: the engine's MAX_OWN_STYLE_CHARS. */
const val MAX_OWN_STYLE = 500

/** The person describes their style; it is saved when they press Save, as the engine reads it once. */
@Composable
private fun OwnStyle(saved: String, actions: Actions) {
    var text by remember(saved) { mutableStateOf(saved) }
    Text(t("style.ownBody"), style = Yozma.Small, modifier = Modifier.padding(bottom = 8.dp))
    OutlinedTextField(
        value = text,
        onValueChange = { text = it.take(MAX_OWN_STYLE) },
        placeholder = { Text(t("style.ownHint"), style = Yozma.Body.copy(color = Yozma.Faint)) },
        textStyle = Yozma.Body,
        minLines = 2,
        modifier = Modifier.fillMaxWidth(),
        shape = RoundedCornerShape(12.dp),
        colors = OutlinedTextFieldDefaults.colors(
            focusedBorderColor = Yozma.Green,
            unfocusedBorderColor = Yozma.LineStrong,
            cursorColor = Yozma.Green,
            focusedContainerColor = Yozma.Paper,
            unfocusedContainerColor = Yozma.Paper,
        ),
    )
    if (text.trim() != saved) {
        Link(t("style.ownSave")) { actions.setOwnStyle(text.trim()) }
    } else if (saved.isBlank()) {
        Text(t("style.ownEmpty"), style = Yozma.Small, modifier = Modifier.padding(top = 6.dp, bottom = 8.dp))
    }
}

/**
 * The engine's own rule (yozma-text, style.rs), so the sample shows what really happens: Casual
 * drops the last full stop, Very casual also the capital a sentence start gave a word.
 */
fun styled(text: String, rule: String): String {
    if (rule == "formal") return text
    val noStop = if (text.endsWith(".") && !text.endsWith("..")) text.dropLast(1) else text
    if (rule == "casual") return noStop
    val out = StringBuilder()
    var atStart = true
    var afterEnd = false
    noStop.forEachIndexed { index, ch ->
        if (ch.isWhitespace() && afterEnd) {
            atStart = true
            afterEnd = false
        }
        if (atStart && ch.isLetter()) {
            atStart = false
            val next = noStop.getOrNull(index + 1)
            out.append(if (next != null && next.isUpperCase()) ch else ch.lowercaseChar())
            return@forEachIndexed
        }
        if (ch.isLetterOrDigit()) {
            atStart = false
            afterEnd = false
        }
        out.append(ch)
        if (ch in ".!?…") afterEnd = true
    }
    return out.toString()
}

fun planName(plan: String) = when (plan) {
    "plus" -> "Plus"
    "pro" -> "Pro"
    "custom" -> t("plan.custom")
    else -> t("plan.free")
}
