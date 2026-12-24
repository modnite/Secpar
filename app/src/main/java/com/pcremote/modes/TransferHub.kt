package com.pcremote.modes

import android.content.ContentValues
import android.content.Context
import android.net.Uri
import android.os.Build
import android.os.Environment
import android.util.Log
import android.provider.DocumentsContract
import android.provider.MediaStore
import android.provider.OpenableColumns
import com.pcremote.agent.AgentConnection
import com.pcremote.agent.AgentState
import com.pcremote.agent.FsEntry
import com.pcremote.agent.Msg
import com.pcremote.agent.PcStore
import com.pcremote.guest.GuestSessions
import com.pcremote.settings.prefsKv
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineExceptionHandler
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeoutOrNull
import java.io.File
import java.io.FileOutputStream
import java.io.OutputStream
import java.util.UUID
import java.util.concurrent.ConcurrentHashMap

data class Transfer(
    val id: String,
    /** Relative path for folder transfers ("Trip/a.jpg"). */
    val name: String,
    val outgoing: Boolean,
    val size: Long,
    val done: Long = 0,
    val status: Status = Status.QUEUED,
    /** Bytes per second, smoothed. */
    val speed: Double = 0.0,
    /** Why it failed, when the PC said. */
    val note: String = "",
    /** False once the computer or this device refused it for good: Resume would do nothing. */
    val resumable: Boolean = true,
) {
    enum class Status { QUEUED, ACTIVE, PAUSED, DONE, FAILED }
    val progress get() = if (size <= 0) (if (status == Status.DONE) 1f else 0f) else (done.toFloat() / size).coerceIn(0f, 1f)
    /** Seconds left, or null while unknown. */
    val eta: Long? get() = if (status == Status.ACTIVE && speed > 1) ((size - done) / speed).toLong() else null
    val finished get() = status == Status.DONE || status == Status.FAILED
}

/** Exponentially smoothed transfer rate. */
class Rate(private val now: () -> Long = System::nanoTime) {
    private var lastT = 0L
    private var lastBytes = 0L
    var bytesPerSec = 0.0
        private set

    fun update(bytes: Long): Double {
        val t = now()
        if (lastT == 0L) { lastT = t; lastBytes = bytes; return bytesPerSec }
        val dt = (t - lastT) / 1e9
        if (dt < 0.25) return bytesPerSec
        val inst = (bytes - lastBytes) / dt
        bytesPerSec = if (bytesPerSec == 0.0) inst else bytesPerSec * 0.7 + inst * 0.3
        lastT = t; lastBytes = bytes
        return bytesPerSec
    }
}

/**
 * Every transfer with one PC, on its own agent connection, alive while anything is moving
 * (kept running in the background by [TransferService]). Uploads go one at a time and resume
 * with the same id; downloads land in Downloads/Secpar keeping their folders.
 */
/** What Browse needs from a computer: its folders, the edits, and downloads. The layout review fixture fakes it. */
interface FsSource {
    val listProblem: String?
    suspend fun list(path: String): List<FsEntry>?
    suspend fun edit(m: Msg): String?
    fun download(path: String): Any
    /** Counts downloads the computer refused. */
    val refusals: kotlinx.coroutines.flow.StateFlow<Int> get() = NO_REFUSALS
}

private val NO_REFUSALS: kotlinx.coroutines.flow.StateFlow<Int> = MutableStateFlow(0)

/** What a row of Transfers can do. The layout review fixture fakes it. */
interface TransferActs {
    fun pause(id: String)
    fun resume(id: String)
    fun cancel(id: String)
    fun clearFinished()
}

class TransferHub private constructor(private val ctx: Context, val pcId: String) : FsSource, TransferActs {
    // A task that fails must never take the app down with it.
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate + CoroutineExceptionHandler { _, e -> Log.w("TransferHub", "transfer task failed", e) })
    override val refusals = MutableStateFlow(0)
    private val _transfers = MutableStateFlow<List<Transfer>>(emptyList())
    val transfers: StateFlow<List<Transfer>> = _transfers
    private val pending = PendingUploads(prefsKv(ctx), pcId)
    private val queue = Channel<PendingUpload>(Channel.UNLIMITED)
    private val queued = ConcurrentHashMap.newKeySet<String>()
    private val paused = ConcurrentHashMap.newKeySet<String>()
    private val replies = ConcurrentHashMap<String, CompletableDeferred<Msg>>()
    private val offers = ConcurrentHashMap.newKeySet<String>()
    private var listing: CompletableDeferred<Msg.FsList>? = null
    /** The folder [listing] waits for: a late answer for another one is not it. */
    @Volatile private var listed = ""
    /** One edit at a time: the computer's answers do not say which one they are for. */
    private val oneEdit = kotlinx.coroutines.sync.Mutex()
    private var uploading = false
    /** What the PC said when it refused the last [list], for the Files screen. */
    @Volatile override var listProblem: String? = null
    @Volatile private var editing: CompletableDeferred<String?>? = null
        private set
    private var current: Pair<String, Job>? = null
    private var conn: AgentConnection? = null

    private class Incoming(val receiver: FileReceiver, val out: OutputStream, val publish: () -> Unit, val discard: () -> Unit, val rate: Rate)
    private val receivers = ConcurrentHashMap<String, Incoming>()

    val online: Boolean get() = conn?.state?.value is AgentState.Online

    /** Opens the connection on first use. */
    @Synchronized
    private fun connection(): AgentConnection {
        conn?.let { return it }
        // A friend's computer is joined already, by the screen that opened it.
        val guest = GuestSessions.isGuest(pcId)
        val pc = if (guest) null else PcStore.get(ctx).all().first { it.id == pcId }
        val c = if (pc == null) (GuestSessions.find(pcId) ?: error("no guest session")).conn else AgentConnection.forPc(pc, scope)
        conn = c
        c.binaryListener = { b -> FileFraming.parse(b)?.let { onChunk(it) } }
        scope.launch { c.incoming.collect(::onMsg) }
        scope.launch {
            c.state.collect { st ->
                if (st is AgentState.Online) pending.all().filter { it.id !in paused }.forEach(::enqueue)
                else receivers.keys.toList().forEach { id -> receivers.remove(id)?.let { runCatching { it.out.close() }; it.discard() }; set(id) { t -> t.copy(status = Transfer.Status.FAILED) } }
                // A friend's connection works once: what it did not finish never will.
                if (guest && st is AgentState.Closed) _transfers.value.filter { !it.finished }.forEach { t ->
                    pending.remove(t.id); set(t.id) { it.copy(status = Transfer.Status.FAILED, speed = 0.0, resumable = false) }
                }
            }
        }
        // One worker for good: a second one after [idleClose] sent two files at once and Pause missed one.
        if (!uploading) { uploading = true; scope.launch { for (u in queue) { runCatching { runUpload(u) }; queued.remove(u.id) } } }
        if (pc != null) scope.launch { c.hello(pc.token, Build.MODEL) }
        TransferService.watch(ctx, this)
        return c
    }

    /** Closes the connection once nothing is moving (the service calls this). */
    @Synchronized
    fun idleClose() {
        if (busy()) return
        if (!GuestSessions.isGuest(pcId)) conn?.close() // the friend's screen closes its own
        conn = null
    }

    fun busy() = _transfers.value.any { it.status == Transfer.Status.ACTIVE || it.status == Transfer.Status.QUEUED }

    private fun set(id: String, f: (Transfer) -> Transfer) = _transfers.update { l -> l.map { if (it.id == id) f(it) else it } }
    private fun add(t: Transfer) = _transfers.update { l -> listOf(t) + l.filterNot { it.id == t.id } }

    // ---- uploads ----

    /** Files picked in the system picker (or shared from another app). [dir]: the computer's folder to put them in. */
    fun send(uris: List<Uri>, dir: String? = null) = scope.launch(Dispatchers.IO) {
        for (u in uris) {
            runCatching { ctx.contentResolver.takePersistableUriPermission(u, android.content.Intent.FLAG_GRANT_READ_URI_PERMISSION) }
            val (name, size) = meta(u)
            queueUpload(u.toString(), name, size, dir)
        }
    }

    /** A whole folder (from the folder picker), keeping its layout on the PC. */
    fun sendTree(tree: Uri, dir: String? = null) = scope.launch(Dispatchers.IO) {
        runCatching { ctx.contentResolver.takePersistableUriPermission(tree, android.content.Intent.FLAG_GRANT_READ_URI_PERMISSION) }
        val root = DocumentsContract.getTreeDocumentId(tree)
        val rootName = queryName(DocumentsContract.buildDocumentUriUsingTree(tree, root)) ?: "Folder"
        walk(tree, root, rootName) { uri, rel, size -> queueUpload(uri.toString(), rel, size, dir) }
    }

    private fun walk(tree: Uri, docId: String, prefix: String, emit: (Uri, String, Long) -> Unit) {
        val children = DocumentsContract.buildChildDocumentsUriUsingTree(tree, docId)
        val cols = arrayOf(DocumentsContract.Document.COLUMN_DOCUMENT_ID, DocumentsContract.Document.COLUMN_DISPLAY_NAME,
            DocumentsContract.Document.COLUMN_MIME_TYPE, DocumentsContract.Document.COLUMN_SIZE)
        ctx.contentResolver.query(children, cols, null, null, null)?.use { c ->
            while (c.moveToNext()) {
                val id = c.getString(0); val name = c.getString(1) ?: continue
                if (c.getString(2) == DocumentsContract.Document.MIME_TYPE_DIR) walk(tree, id, "$prefix/$name", emit)
                else emit(DocumentsContract.buildDocumentUriUsingTree(tree, id), "$prefix/$name", if (c.isNull(3)) -1 else c.getLong(3))
            }
        }
    }

    private fun queueUpload(uri: String, name: String, size: Long, dir: String? = null) {
        val id = UUID.randomUUID().toString()
        if (size < 0) { add(Transfer(id, name, true, 0, status = Transfer.Status.FAILED, resumable = false)); return }
        val p = PendingUpload(id, uri, name, size, dir)
        pending.add(p)
        add(Transfer(id, name, true, size))
        scope.launch { connection(); enqueue(p) }
    }

    private fun enqueue(p: PendingUpload) {
        if (_transfers.value.none { it.id == p.id }) add(Transfer(p.id, p.name, true, p.size))
        if (queued.add(p.id)) queue.trySend(p)
    }

    private suspend fun runUpload(p: PendingUpload) {
        if (p.id in paused) return
        val c = connection()
        c.state.first { it is AgentState.Online }
        if (p.id in paused) return // cancelled while the computer was away
        set(p.id) { it.copy(status = Transfer.Status.ACTIVE) }
        val ready = CompletableDeferred<Msg>().also { replies[p.id + ":ready"] = it }
        val done = CompletableDeferred<Msg>().also { replies[p.id + ":done"] = it }
        val rate = Rate()
        var refused = false
        var failure: Exception? = null
        val job = scope.launch(Dispatchers.IO) {
            try {
                FileSender(UUID.fromString(p.id), p.name, p.size, { ctx.contentResolver.openInputStream(Uri.parse(p.uri))!! }, { c.send(it) }, c::sendBinary,
                    onProgress = { pr -> val bytes = (pr * p.size).toLong(); val s = rate.update(bytes); set(p.id) { it.copy(done = bytes, speed = s) } },
                    backlog = c::backlog, dir = p.dir,
                    pace = Yielding.Transfer(pcId) { !Yielding.isLocal(c.connectedHost) },
                ).run {
                    when (val r = withTimeoutOrNull(15_000) { ready.await() }) {
                        is Msg.FileReady -> r.offset
                        is Msg.FileError -> { refused = true; throw IllegalStateException("refused: ${r.code}") }
                        else -> throw IllegalStateException("not ready")
                    }
                }
            } catch (e: CancellationException) { throw e }
            catch (e: Exception) { failure = e }
        }
        current = p.id to job
        try {
            job.join()
            if (job.isCancelled) return // paused or cancelled: state already set
            if (failure != null) {
                // A refusal won't change by retrying (the PC has file transfer off); anything else resumes on reconnect.
                if (refused) {
                    pending.remove(p.id)
                    set(p.id) { it.copy(status = Transfer.Status.FAILED, speed = 0.0, note = ctx.getString(com.pcremote.R.string.pcr_files_refused), resumable = false) }
                } else set(p.id) { it.copy(status = Transfer.Status.FAILED, speed = 0.0) }
                return
            }
            val r = withTimeoutOrNull(120_000 + p.size / 20_000) { done.await() }
            if (r is Msg.FileDone) {
                pending.remove(p.id)
                set(p.id) { it.copy(done = it.size, status = Transfer.Status.DONE, speed = 0.0) }
            } else {
                if (r is Msg.FileError) pending.remove(p.id) // refused; resuming won't help
                set(p.id) { it.copy(status = Transfer.Status.FAILED, speed = 0.0, resumable = r !is Msg.FileError) }
            }
        } catch (e: Exception) {
            set(p.id) { it.copy(status = Transfer.Status.FAILED, speed = 0.0) } // stays pending: resumes on reconnect
        } finally {
            current = null
            replies.remove(p.id + ":ready"); replies.remove(p.id + ":done")
        }
    }

    /** Stops an upload; the PC keeps what it has, so [resume] continues from there. */
    override fun pause(id: String) {
        paused += id
        if (current?.first == id) current?.second?.cancel()
        set(id) { it.copy(status = Transfer.Status.PAUSED, speed = 0.0) }
    }

    override fun resume(id: String) {
        paused -= id
        val p = pending.all().firstOrNull { it.id == id } ?: return
        set(id) { it.copy(status = Transfer.Status.QUEUED) }
        scope.launch { connection(); enqueue(p) }
    }

    /** Stops a transfer for good and drops its partial file on both sides. */
    override fun cancel(id: String) {
        paused += id
        if (current?.first == id) current?.second?.cancel()
        pending.remove(id)
        receivers.remove(id)?.let { runCatching { it.out.close() }; it.discard() }
        conn?.sendIfOnline(Msg.FileCancel(id))
        _transfers.update { l -> l.filterNot { it.id == id } }
    }

    /** A failed upload goes for good too, or it came back at the next connection. */
    override fun clearFinished() {
        _transfers.value.filter { it.status == Transfer.Status.FAILED }.forEach { cancel(it.id) }
        _transfers.update { l -> l.filterNot { it.finished } }
    }

    // ---- downloads ----

    /** A `file.offer` seen by any connection to this PC: accept it here (once). */
    fun offer(m: Msg.FileOffer) {
        if (!offers.add(m.id)) return
        scope.launch {
            val c = connection()
            c.state.first { it is AgentState.Online }
            val target = withContext(Dispatchers.IO) { openDownload(m.name) } ?: run {
                add(Transfer(m.id, m.name, outgoing = false, size = m.size, status = Transfer.Status.FAILED))
                c.send(Msg.FileReject(m.id)); return@launch
            }
            val (out, publish, discard) = target
            receivers[m.id] = Incoming(FileReceiver(UUID.fromString(m.id), m.size, out), out, publish, discard, Rate())
            add(Transfer(m.id, m.name, outgoing = false, size = m.size, status = Transfer.Status.ACTIVE))
            c.send(Msg.FileAccept(m.id, 0))
        }
    }

    private fun onChunk(c: FileFraming.Chunk) {
        val id = c.id.toString()
        val inc = receivers[id] ?: return
        inc.receiver.onChunk(c)
        val bytes = (inc.receiver.progress * (_transfers.value.firstOrNull { it.id == id }?.size ?: 0)).toLong()
        val s = inc.rate.update(bytes)
        set(id) { it.copy(done = bytes, speed = s) }
    }

    private fun onMsg(m: Msg) {
        when (m) {
            is Msg.FileReady -> replies.remove(m.id + ":ready")?.complete(m)
            is Msg.FileDone -> replies.remove(m.id + ":done")?.complete(m)
            is Msg.FileError -> {
                replies.remove(m.id + ":ready")?.complete(m); replies.remove(m.id + ":done")?.complete(m)
                receivers.remove(m.id)?.let { runCatching { it.out.close() }; it.discard() }
                set(m.id) { it.copy(status = Transfer.Status.FAILED, speed = 0.0) }
            }
            is Msg.FileOffer -> offer(m)
            is Msg.FileEnd -> scope.launch(Dispatchers.IO) {
                val inc = receivers.remove(m.id) ?: return@launch
                val ok = inc.receiver.finish(m.sha256)
                runCatching { inc.out.close() }
                if (ok) inc.publish() else inc.discard()
                set(m.id) { it.copy(done = if (ok) it.size else it.done, status = if (ok) Transfer.Status.DONE else Transfer.Status.FAILED, speed = 0.0) }
            }
            is Msg.FsList -> if (m.path == listed) listing?.complete(m)
            is Msg.FsDone -> editing?.complete(null)
            is Msg.Error -> if (m.of == "fs.list") {
                listProblem = m.msg.ifBlank { m.code }
                listing?.complete(Msg.FsList("", emptyList()))
            } else if (m.of == "fs.get") refusals.update { it + 1 }
            else if (m.of in EDITS) editing?.complete(editProblem(m.of!!, m.code))
            else -> {}
        }
    }

    // ---- browsing the PC ----

    /** A folder on the PC ("" = its folders and drives); null if unreachable. */
    override suspend fun list(path: String): List<FsEntry>? {
        val c = runCatching { connection() }.getOrNull() ?: return null
        withTimeoutOrNull(10_000) { c.state.first { it is AgentState.Online } } ?: return null
        val d = CompletableDeferred<Msg.FsList>()
        listed = path; listing = d
        listProblem = null
        c.send(Msg.FsList(path))
        val reply = withTimeoutOrNull(10_000) { d.await() } ?: return null
        return if (listProblem != null) null else reply.entries
    }

    /**
     * Makes, renames, moves or deletes on the computer (cap `fsedit`), as the desktop's Files does.
     * Null when it worked; otherwise what to tell the person.
     */
    override suspend fun edit(m: Msg): String? = oneEdit.withLock {
        val c = runCatching { connection() }.getOrNull() ?: return@withLock ctx.getString(com.pcremote.R.string.pcr_files_offline)
        withTimeoutOrNull(10_000) { c.state.first { it is AgentState.Online } } ?: return@withLock ctx.getString(com.pcremote.R.string.pcr_files_offline)
        val d = CompletableDeferred<String?>()
        editing = d
        c.send(m)
        withTimeoutOrNull(30_000) { d.await() } ?: ctx.getString(com.pcremote.R.string.pcr_files_offline)
    }

    /** Downloads a file or a whole folder from the PC. */
    override fun download(path: String) = scope.launch {
        val c = connection()
        c.state.first { it is AgentState.Online }
        c.send(Msg.FsGet(path))
    }

    // ---- storage ----

    private fun meta(u: Uri): Pair<String, Long> {
        var name = u.lastPathSegment ?: "file"; var size = -1L
        runCatching {
            ctx.contentResolver.query(u, arrayOf(OpenableColumns.DISPLAY_NAME, OpenableColumns.SIZE), null, null, null)?.use { c ->
                if (c.moveToFirst()) {
                    c.getString(0)?.let { name = it }
                    if (!c.isNull(1)) size = c.getLong(1)
                }
            }
        }
        if (size <= 0) size = runCatching { ctx.contentResolver.openAssetFileDescriptor(u, "r")?.use { it.length } }.getOrNull() ?: -1L
        return name to size
    }

    private fun queryName(u: Uri): String? = runCatching {
        ctx.contentResolver.query(u, arrayOf(DocumentsContract.Document.COLUMN_DISPLAY_NAME), null, null, null)?.use { c -> if (c.moveToFirst()) c.getString(0) else null }
    }.getOrNull()

    /** Downloads/Secpar/<relative path>; app-specific Downloads before Android 10 (no permission needed). */
    private fun openDownload(name: String): Triple<OutputStream, () -> Unit, () -> Unit>? = runCatching {
        val parts = safeParts(name)
        val file = parts.last()
        val sub = parts.dropLast(1).joinToString("/")
        if (Build.VERSION.SDK_INT >= 29) {
            val cv = ContentValues().apply {
                put(MediaStore.Downloads.DISPLAY_NAME, file)
                put(MediaStore.Downloads.RELATIVE_PATH, Environment.DIRECTORY_DOWNLOADS + "/Secpar" + (if (sub.isEmpty()) "" else "/$sub"))
                put(MediaStore.Downloads.IS_PENDING, 1)
            }
            val uri = ctx.contentResolver.insert(MediaStore.Downloads.EXTERNAL_CONTENT_URI, cv)!!
            Triple(ctx.contentResolver.openOutputStream(uri)!!,
                { ctx.contentResolver.update(uri, ContentValues().apply { put(MediaStore.Downloads.IS_PENDING, 0) }, null, null); Unit },
                { ctx.contentResolver.delete(uri, null, null); Unit })
        } else {
            val dir = File(File(ctx.getExternalFilesDir(Environment.DIRECTORY_DOWNLOADS), "Secpar"), sub).apply { mkdirs() }
            var f = File(dir, file); var n = 1
            while (f.exists()) f = File(dir, "${file.substringBeforeLast('.')} (${n++})" + (if ('.' in file) "." + file.substringAfterLast('.') else ""))
            val out = f
            Triple(FileOutputStream(out), {}, { out.delete(); Unit })
        }
    }.getOrNull()

    companion object {
        private val hubs = ConcurrentHashMap<String, TransferHub>()
        fun get(ctx: Context, pcId: String): TransferHub = hubs.getOrPut(pcId) { TransferHub(ctx.applicationContext, pcId) }
        fun all(): Collection<TransferHub> = hubs.values

        val EDITS = setOf("fs.mkdir", "fs.rename", "fs.move", "fs.delete")

        /** Plain words for a refused edit, the same as the desktop's Files. */
        fun editProblem(of: String, code: String): String {
            val what = when (of) {
                "fs.mkdir" -> "The folder could not be made"
                "fs.rename" -> "That could not be renamed"
                "fs.move" -> "That could not be moved"
                else -> "That could not be deleted"
            }
            return when (code) {
                "unsupported" -> "Changing files is off on this computer"
                "forbidden" -> "Friends cannot change files on this computer."
                "protected" -> "$what. Secpar does not change system folders or drive roots."
                "bad_name" -> "$what. Names cannot be empty or use \\ / : * ? \" < > |."
                "exists" -> "$what. Something with that name is already there."
                "missing" -> "$what. It is no longer there."
                "into_itself" -> "A folder cannot be moved into itself."
                else -> "$what. It may be in use, or this computer's account cannot change it."
            }
        }

        /** A PC-supplied relative path as safe folder/file names (no `..`, no empty parts). */
        fun safeParts(name: String): List<String> =
            name.split('/', '\\').filter { it.isNotBlank() && it != "." && it != ".." }.map { it.replace(Regex("""[\x00-\x1f:*?"<>|]"""), "_") }
                .ifEmpty { listOf("file") }
    }
}
