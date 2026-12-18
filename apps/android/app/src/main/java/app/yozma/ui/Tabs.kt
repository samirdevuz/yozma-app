package app.yozma.ui

import android.view.Gravity
import android.widget.EditText
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.systemBarsPadding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.OutlinedTextFieldDefaults
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.toArgb
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.viewinterop.AndroidView
import androidx.core.content.res.ResourcesCompat
import androidx.core.widget.doAfterTextChanged
import app.yozma.R
import app.yozma.core.NoteItem
import app.yozma.core.SnippetItem

@Composable
private fun Field(value: String, onChange: (String) -> Unit, label: String, singleLine: Boolean = true) {
    OutlinedTextField(
        value = value,
        onValueChange = onChange,
        label = { Text(label, style = Yozma.Small) },
        textStyle = Yozma.Body,
        singleLine = singleLine,
        modifier = Modifier.fillMaxWidth(),
        shape = RoundedCornerShape(12.dp),
        colors = OutlinedTextFieldDefaults.colors(
            focusedBorderColor = Yozma.Green,
            unfocusedBorderColor = Yozma.LineStrong,
            cursorColor = Yozma.Green,
            focusedLabelColor = Yozma.Green,
            focusedContainerColor = Yozma.Paper,
            unfocusedContainerColor = Yozma.Paper,
        ),
    )
}

/** The photo heading each tab, as in the Hub, with what the tab is for. */
@Composable
private fun TabBanner(image: Int, title: String, body: String) {
    Spacer(Modifier.height(4.dp))
    Banner(image, title, body)
    Spacer(Modifier.height(14.dp))
}

/** A question with one text answer, in the app's colours. */
@Composable
fun TextDialog(
    title: String,
    hint: String,
    initial: String = "",
    confirm: String,
    note: String? = null,
    onDismiss: () -> Unit,
    onConfirm: (String) -> Unit,
) {
    var text by remember { mutableStateOf(initial) }
    AlertDialog(
        onDismissRequest = onDismiss,
        containerColor = Yozma.Paper,
        title = { Text(title, style = Yozma.Heading) },
        text = {
            Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                Field(text, { text = it }, hint, singleLine = false)
                note?.let { Text(it, style = Yozma.Small) }
            }
        },
        confirmButton = { Text(confirm, style = Yozma.Label.copy(color = Yozma.Green), modifier = Modifier.clickable { onConfirm(text.trim()) }.padding(12.dp)) },
        dismissButton = { Text(t("common.cancel"), style = Yozma.Label.copy(color = Yozma.Muted), modifier = Modifier.clickable(onClick = onDismiss).padding(12.dp)) },
    )
}

@Composable
fun DictionaryTab(state: AppState, actions: Actions) {
    var term by remember { mutableStateOf("") }
    var heard by remember { mutableStateOf("") }
    // The ready-made list works inside and is never shown: only one's own and learned words are.
    val own = state.library.terms.filter { it.own }
    // The plan's cap on one's own words, when it has one. The server decides; this only explains.
    val limit = state.account?.dictionaryWords?.toInt()
    val full = limit != null && own.size >= limit

    LazyColumn(Modifier.fillMaxSize().padding(horizontal = 16.dp)) {
        item {
            TabBanner(R.drawable.art_banner_dictionary, t("tab.dictionary"), t("dict.explain"))
            // Far below the limit the count is only noise.
            if (limit != null && own.size * 2 >= limit) {
                Text(t("dict.count", own.size, limit), style = Yozma.Small, modifier = Modifier.padding(start = 4.dp, bottom = 8.dp))
            }
            if (full) {
                CardBox(Modifier.padding(bottom = 12.dp)) {
                    Text(t("dict.fullNote", limit ?: 0), style = Yozma.Body)
                    Spacer(Modifier.height(8.dp))
                    Text(
                        t("settings.plans"),
                        style = Yozma.Label.copy(color = Yozma.Green),
                        modifier = Modifier.clickable { actions.openUrl("https://yozma.app/#pricing") }.padding(vertical = 4.dp),
                    )
                }
            }
            CardBox {
                Field(term, { term = it }, t("dict.word"))
                Spacer(Modifier.height(8.dp))
                Field(heard, { heard = it }, t("dict.heard"))
                Spacer(Modifier.height(12.dp))
                PrimaryButton(t("dict.add")) {
                    if (term.isNotBlank()) {
                        actions.addTerm(term, heard)
                        term = ""
                        heard = ""
                    }
                }
            }
            Spacer(Modifier.height(16.dp))
            if (own.isEmpty()) Text(t("dict.none"), style = Yozma.Small, modifier = Modifier.padding(start = 4.dp, bottom = 8.dp))
        }
        items(own, key = { "own:" + it.term }) { entry ->
            CardBox(Modifier.padding(bottom = 8.dp), padding = 14.dp) {
                Row(verticalAlignment = Alignment.CenterVertically) {
                    Column(Modifier.weight(1f)) {
                        Text(entry.term, style = Yozma.Label)
                        if (entry.soundsLike.isNotEmpty()) Text(entry.soundsLike.joinToString(", "), style = Yozma.Small)
                    }
                    SmallAction(t("common.delete")) { actions.deleteTerm(entry.term) }
                }
            }
        }
        item { Spacer(Modifier.height(24.dp)) }
    }
}

@Composable
fun SnippetsTab(state: AppState, actions: Actions) {
    var editing by remember { mutableStateOf<SnippetItem?>(null) }
    var creating by remember { mutableStateOf(false) }

    LazyColumn(Modifier.fillMaxSize().padding(horizontal = 16.dp)) {
        item {
            TabBanner(R.drawable.art_banner_snippets, t("tab.snippets"), t("snip.explain"))
            PrimaryButton("+  " + t("snip.new")) { creating = true }
            Spacer(Modifier.height(16.dp))
            if (state.library.snippets.isEmpty()) Text(t("snip.none"), style = Yozma.Small, modifier = Modifier.padding(start = 4.dp))
        }
        items(state.library.snippets, key = { it.id }) { snippet ->
            CardBox(Modifier.padding(bottom = 10.dp), padding = 16.dp, onClick = { editing = snippet }) {
                Text(
                    snippet.trigger,
                    style = Yozma.Label.copy(color = Yozma.Green, fontSize = 14.sp),
                    modifier = Modifier
                        .clip(RoundedCornerShape(50))
                        .background(Yozma.GreenSoft)
                        .padding(horizontal = 12.dp, vertical = 5.dp),
                )
                Spacer(Modifier.height(10.dp))
                Text(snippet.body, style = Yozma.Body, maxLines = 3, overflow = TextOverflow.Ellipsis)
            }
        }
    }

    if (creating || editing != null) {
        SnippetDialog(
            snippet = editing,
            onDismiss = {
                creating = false
                editing = null
            },
            onDelete = editing?.let { current -> { actions.deleteSnippet(current.id); editing = null } },
        ) { trigger, body ->
            actions.saveSnippet(editing?.id, trigger, body)
            creating = false
            editing = null
        }
    }
}

@Composable
private fun SnippetDialog(snippet: SnippetItem?, onDismiss: () -> Unit, onDelete: (() -> Unit)?, onSave: (String, String) -> Unit) {
    var trigger by remember { mutableStateOf(snippet?.trigger.orEmpty()) }
    var body by remember { mutableStateOf(snippet?.body.orEmpty()) }
    AlertDialog(
        onDismissRequest = onDismiss,
        containerColor = Yozma.Paper,
        title = { Text(if (snippet == null) t("snip.new") else t("snip.title"), style = Yozma.Heading) },
        text = {
            Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                Field(trigger, { trigger = it }, t("snip.trigger"))
                Field(body, { body = it }, t("snip.body"), singleLine = false)
                onDelete?.let { Text(t("common.delete"), style = Yozma.Label.copy(color = Yozma.Muted), modifier = Modifier.clickable(onClick = it).padding(vertical = 8.dp)) }
            }
        },
        confirmButton = {
            Text(
                t("common.save"),
                style = Yozma.Label.copy(color = Yozma.Green),
                modifier = Modifier.clickable { if (trigger.isNotBlank() && body.isNotBlank()) onSave(trigger, body) }.padding(12.dp),
            )
        },
        dismissButton = { Text(t("common.cancel"), style = Yozma.Label.copy(color = Yozma.Muted), modifier = Modifier.clickable(onClick = onDismiss).padding(12.dp)) },
    )
}

@Composable
fun NotesTab(state: AppState, actions: Actions) {
    LazyColumn(Modifier.fillMaxSize().padding(horizontal = 16.dp)) {
        item {
            TabBanner(R.drawable.art_banner_notes, t("tab.notes"), t("notes.explain"))
            PrimaryButton("+  " + t("notes.new")) { state.creatingNote = true }
            Spacer(Modifier.height(16.dp))
            if (state.library.notes.isEmpty()) Text(t("notes.none"), style = Yozma.Small, modifier = Modifier.padding(start = 4.dp))
        }
        items(state.library.notes, key = { it.id }) { note ->
            CardBox(Modifier.padding(bottom = 10.dp), padding = 16.dp, onClick = { state.editingNote = note }) {
                Text(note.body.ifBlank { t("notes.empty") }, style = Yozma.Body, maxLines = 4, overflow = TextOverflow.Ellipsis)
                Spacer(Modifier.height(8.dp))
                Text("${I18n.day(note.updatedAtMs)}, ${timeOfDay(note.updatedAtMs)}", style = Yozma.Small.copy(color = Yozma.Faint))
            }
        }
    }
}

/**
 * A note open for writing. The field is a platform EditText, like the one in onboarding, so the
 * floating button finds it and dictation works here as in any other app.
 */
@Composable
fun NoteEditor(state: AppState, actions: Actions, note: NoteItem?) {
    var body by remember(note?.id) { mutableStateOf(note?.body.orEmpty()) }
    // The id once the note exists, and what was last written, so saving twice changes nothing.
    var savedId by remember(note?.id) { mutableStateOf(note?.id) }
    var saved by remember(note?.id) { mutableStateOf(note?.body.orEmpty()) }
    var creating by remember(note?.id) { mutableStateOf(false) }
    fun persist() {
        val text = body
        if (text == saved || (savedId == null && text.isBlank())) return
        // A new note still on its way: wait for its id rather than create a second one.
        if (savedId == null && creating) return
        if (savedId == null) creating = true
        actions.saveNote(savedId, text) { id ->
            savedId = id
            saved = text
            creating = false
        }
    }
    DisposableEffect(note?.id) {
        state.onLeave = { persist() }
        onDispose { state.onLeave = null }
    }
    fun close() {
        persist()
        state.editingNote = null
        state.creatingNote = false
    }
    Column(Modifier.fillMaxSize().background(Yozma.Backdrop).systemBarsPadding()) {
        TopBar(if (note == null) t("notes.new") else t("tab.notes"), onBack = { close() }) {
            if (note != null) {
                SmallAction(t("common.delete")) {
                    state.onLeave = null
                    actions.deleteNote(note.id)
                    state.editingNote = null
                }
            }
            SmallAction(t("common.save")) { close() }
        }
        AndroidView(
            factory = { context ->
                EditText(context).apply {
                    gravity = Gravity.TOP or Gravity.START
                    background = null
                    textSize = 17f
                    setTextColor(Yozma.Ink.toArgb())
                    typeface = ResourcesCompat.getFont(context, R.font.onest_regular)
                    hint = t("notes.hint")
                    setText(body)
                    doAfterTextChanged { body = it?.toString().orEmpty() }
                    requestFocus()
                }
            },
            modifier = Modifier
                .padding(horizontal = 16.dp)
                .padding(bottom = 16.dp)
                .fillMaxWidth()
                .weight(1f)
                .clip(RoundedCornerShape(16.dp))
                .background(Yozma.Paper)
                .border(1.dp, Yozma.Line, RoundedCornerShape(16.dp))
                .padding(16.dp),
        )
    }
}
