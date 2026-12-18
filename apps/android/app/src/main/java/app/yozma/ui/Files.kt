package app.yozma.ui

import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import app.yozma.R

/** 75 → "1:15", 3725 → "1:02:05": how far into a file the reading is. */
fun clock(seconds: Long): String {
    val whole = seconds.coerceAtLeast(0)
    val hours = whole / 3600
    val minutes = (whole % 3600) / 60
    val rest = (whole % 60).toString().padStart(2, '0')
    return if (hours > 0) "$hours:${minutes.toString().padStart(2, '0')}:$rest" else "$minutes:$rest"
}

/** Whole minutes, rounded up, so a few seconds left never read as none. */
fun minutesUp(seconds: Long): Long = (seconds.coerceAtLeast(0) + 59) / 60

/** What to say when a file did not become text. A stop the person asked for says nothing. */
fun fileMessage(failed: FileStage.Failed): String? = when (failed.code) {
    "cancelled" -> null
    "too_long" -> t("files.err.tooLong", minutesUp(failed.seconds), failed.left / 60)
    "plan" -> t("files.locked")
    "quota" -> t("files.err.quota")
    "unsupported" -> t("files.err.unsupported")
    "broken" -> t("files.err.broken")
    "empty" -> t("files.err.empty")
    "offline" -> t("files.err.offline")
    "signed_out" -> t("files.err.signedOut")
    "busy" -> t("files.err.busy")
    else -> t("files.err.failed")
}

/**
 * Files and voice messages to text, Plus and Pro. A file comes from the picker here, or from
 * another app's share sheet: in Telegram, a voice message's Share, then Yozma. The phone decodes
 * it, the core cuts it into parts of at most five minutes and sends them. Nothing is kept.
 */
@Composable
fun FilesTab(state: AppState, actions: Actions) {
    val account = state.account
    // The server decides; this only explains, and leaves the page open when it does not say.
    val locked = account?.files == false
    val left = account?.fileSecondsLeft?.toLong()
    val stage = state.file

    Column(Modifier.fillMaxSize().verticalScroll(rememberScrollState()).padding(horizontal = 16.dp)) {
        Spacer(Modifier.height(4.dp))
        Banner(R.drawable.art_banner_notes, t("tab.files"), t("files.intro"))
        Spacer(Modifier.height(14.dp))
        if (locked) {
            CardBox {
                Text(t("files.locked"), style = Yozma.Body)
                Spacer(Modifier.height(8.dp))
                PlansLink(actions)
            }
            return@Column
        }
        if (left != null) {
            Text(t("files.left", minutesUp(left)), style = Yozma.Small, modifier = Modifier.padding(start = 4.dp, bottom = 8.dp))
        }
        (stage as? FileStage.Failed)?.let { failed ->
            fileMessage(failed)?.let { message ->
                CardBox(Modifier.padding(bottom = 12.dp)) {
                    Text(message, style = Yozma.Body)
                    if (failed.code in listOf("plan", "quota", "too_long")) {
                        Spacer(Modifier.height(8.dp))
                        PlansLink(actions)
                    }
                }
            }
        }
        when (stage) {
            is FileStage.Busy -> CardBox {
                Text(
                    if (stage.stage == "sending") t("files.sending", stage.part, stage.parts) else t("files.reading", clock(stage.seconds)),
                    style = Yozma.Body,
                )
                if (stage.stage == "sending" && stage.parts > 0) {
                    Spacer(Modifier.height(10.dp))
                    Meter((stage.part - 1).toFloat() / stage.parts, Yozma.Line, Yozma.Green)
                }
                Spacer(Modifier.height(12.dp))
                SecondaryButton(t("files.cancel")) { actions.cancelFile() }
            }
            is FileStage.Done -> Result(stage.text, partial = false, state, actions)
            is FileStage.Failed -> if (stage.text.isNotBlank()) Result(stage.text, partial = true, state, actions) else Pick(actions)
            FileStage.Idle -> Pick(actions)
        }
        Spacer(Modifier.height(24.dp))
    }
}

@Composable
private fun Pick(actions: Actions) {
    CardBox {
        Text(t("files.how"), style = Yozma.Body)
        Spacer(Modifier.height(6.dp))
        Text(t("files.kinds"), style = Yozma.Small)
        Spacer(Modifier.height(14.dp))
        PrimaryButton(t("files.pick")) { actions.pickAudioFile() }
    }
}

@Composable
private fun Result(text: String, partial: Boolean, state: AppState, actions: Actions) {
    CardBox {
        if (partial) {
            Text(t("files.partial"), style = Yozma.Small)
            Spacer(Modifier.height(6.dp))
        }
        SelectionContainer { Text(text, style = Yozma.Body) }
        Spacer(Modifier.height(14.dp))
        Row(horizontalArrangement = Arrangement.spacedBy(10.dp)) {
            PrimaryButton(t("files.copy"), Modifier.weight(1f)) {
                actions.copy(text)
                state.toast = t("files.copied")
            }
            SecondaryButton(t("files.share"), Modifier.weight(1f)) { actions.shareText(text) }
        }
        Spacer(Modifier.height(6.dp))
        Text(
            t("files.another"),
            style = Yozma.Label.copy(color = Yozma.Green),
            modifier = Modifier.clickable { state.file = FileStage.Idle }.padding(vertical = 8.dp),
        )
    }
}

@Composable
private fun PlansLink(actions: Actions) {
    Text(
        t("settings.plans"),
        style = Yozma.Label.copy(color = Yozma.Green),
        modifier = Modifier.clickable { actions.openUrl("https://yozma.app/#pricing") }.padding(vertical = 4.dp),
    )
}
