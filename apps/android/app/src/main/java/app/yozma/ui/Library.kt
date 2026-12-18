package app.yozma.ui

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import app.yozma.core.DictionaryTerm
import app.yozma.core.HistoryItem
import app.yozma.core.InsightSummary
import app.yozma.core.NoteItem
import app.yozma.core.PhoneSettings
import app.yozma.core.SnippetItem

enum class Tab { HOME, DICTIONARY, SNIPPETS, NOTES, FILES }

/** What the tabs show, read from the local database off the main thread and swapped in at once. */
class Library {
    var history by mutableStateOf<List<HistoryItem>>(emptyList())
    var terms by mutableStateOf<List<DictionaryTerm>>(emptyList())
    var snippets by mutableStateOf<List<SnippetItem>>(emptyList())
    var notes by mutableStateOf<List<NoteItem>>(emptyList())
    var insights by mutableStateOf<InsightSummary?>(null)
    var settings by mutableStateOf<PhoneSettings?>(null)
    var retention by mutableStateOf("month")

    class Snapshot(
        val history: List<HistoryItem>,
        val terms: List<DictionaryTerm>,
        val snippets: List<SnippetItem>,
        val notes: List<NoteItem>,
        val insights: InsightSummary?,
        val settings: PhoneSettings,
        val retention: String,
    )

    fun take(snapshot: Snapshot) {
        history = snapshot.history
        terms = snapshot.terms
        snippets = snapshot.snippets
        notes = snapshot.notes
        insights = snapshot.insights
        settings = snapshot.settings
        retention = snapshot.retention
    }
}

/** What the tabs and settings ask the activity to do, beyond setup. */
interface LibraryActions {
    fun reload()
    fun copy(text: String)
    fun report(item: HistoryItem, expected: String)
    fun deleteHistoryItem(id: String)
    fun clearHistory()
    fun setRetention(retention: String)
    fun addTerm(term: String, soundsLike: String)
    fun deleteTerm(term: String)
    fun saveSnippet(id: Long?, trigger: String, body: String)
    fun deleteSnippet(id: Long)
    /** `onSaved` gets the note's id, so a new note is created once and then updated. */
    fun saveNote(id: Long?, body: String, onSaved: (Long) -> Unit = {})
    fun deleteNote(id: Long)
    fun deleteAccount()
}
