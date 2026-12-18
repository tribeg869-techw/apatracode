//! English-keyed translations with an Indonesian table.

use std::sync::atomic::{AtomicU8, Ordering};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Language {
    #[default]
    En,
    Id,
}

impl Language {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "en" => Some(Self::En),
            "id" => Some(Self::Id),
            _ => None,
        }
    }

    pub fn code(self) -> &'static str {
        match self {
            Self::En => "en",
            Self::Id => "id",
        }
    }
}

pub const ENTRIES: &[(&str, &str)] = &[
    ("Guard", "Guard"),
    ("Forge", "Forge"),
    ("Blaze", "Blaze"),
    ("Spark", "Spark"),
    ("Inferno", "Inferno"),
    (
        "Guard: read auto, write and shell ask",
        "Guard: baca otomatis, tulis dan shell tanya",
    ),
    (
        "Forge: workspace write auto, shell asks",
        "Forge: tulis workspace otomatis, shell tanya",
    ),
    (
        "Blaze: nothing asks, tools run automatically",
        "Blaze: tidak ada yang bertanya, tool berjalan otomatis",
    ),
    (
        "Blaze — all tools run without asking",
        "Blaze — semua tool berjalan tanpa bertanya",
    ),
    ("Settings", "Pengaturan"),
    ("Models", "Model"),
    ("MCP", "MCP"),
    ("General", "Umum"),
    ("Environment", "Lingkungan"),
    ("Permission", "Izin"),
    ("Permission preset", "Preset izin"),
    ("Language", "Bahasa"),
    ("English", "Inggris"),
    ("Indonesian", "Indonesia"),
    ("Appearance", "Tampilan"),
    ("Dark", "Gelap"),
    ("Light", "Terang"),
    ("Context", "Konteks"),
    ("Compact now", "Ringkas sekarang"),
    ("Compaction", "Pemadatan"),
    ("Automatic compaction", "Pemadatan otomatis"),
    ("Trigger at %", "Picu pada %"),
    ("Keep tokens", "Simpan token"),
    ("Context compacted", "Konteks diringkas"),
    ("Providers", "Penyedia"),
    ("Default model", "Model bawaan"),
    ("Test", "Uji"),
    ("Testing…", "Menguji…"),
    ("Connected", "Terhubung"),
    ("Disconnected", "Terputus"),
    ("Remove", "Hapus"),
    ("Reconnect", "Sambung ulang"),
    ("Add provider", "Tambah penyedia"),
    ("Add server", "Tambah server"),
    ("Save", "Simpan"),
    ("Cancel", "Batal"),
    ("Close", "Tutup"),
    ("Delete", "Hapus"),
    ("Enabled", "Aktif"),
    ("Disabled", "Nonaktif"),
    ("Name", "Nama"),
    ("Service", "Layanan"),
    ("Base URL", "URL dasar"),
    ("API key", "Kunci API"),
    ("Send", "Kirim"),
    ("Stop", "Hentikan"),
    ("New chat", "Obrolan baru"),
    ("Sessions", "Sesi"),
    ("Files", "Berkas"),
    ("Find", "Cari"),
    ("Changes", "Perubahan"),
    ("Terminal", "Terminal"),
    ("Approval", "Persetujuan"),
    ("Allow once", "Izinkan sekali"),
    ("Allow session", "Izinkan sesi"),
    ("Deny", "Tolak"),
    ("Approval required", "Persetujuan diperlukan"),
    ("No sessions yet", "Belum ada sesi"),
    ("No changes yet", "Belum ada perubahan"),
    ("No files", "Tidak ada berkas"),
    ("Follow up", "Tindak lanjut"),
    ("Message", "Pesan"),
    ("Ready", "Siap"),
    ("Error", "Kesalahan"),
    ("Retry", "Coba lagi"),
    ("Quit", "Keluar"),
    ("Help", "Bantuan"),
    ("Thinking…", "Berpikir…"),
    ("Working…", "Bekerja…"),
    ("Toggle spark/inferno mode", "Ganti mode spark/inferno"),
    ("Tasks", "Tugas"),
    ("Tools", "Tool"),
    ("Enabled tools", "Tool aktif"),
    ("Open settings", "Buka pengaturan"),
    ("Servers", "Server"),
    ("Read-only", "Hanya baca"),
    ("Command", "Perintah"),
    ("URL", "URL"),
    ("Headers", "Header"),
    ("Environment variables", "Variabel lingkungan"),
    ("Test connection", "Uji koneksi"),
    ("Model test failed", "Uji model gagal"),
    ("Model test succeeded", "Uji model berhasil"),
    ("Switch to spark mode", "Beralih ke mode spark"),
    ("Switch to inferno mode", "Beralih ke mode inferno"),
    ("a turn is already running", "giliran masih berjalan"),
    ("(no diff preview)", "(tanpa pratinjau diff)"),
    (
        "y allow once · a allow session · n deny",
        "y izinkan sekali · a izinkan sesi · n tolak",
    ),
    ("approval needed", "persetujuan diperlukan"),
    (
        "input (Enter send · Tab mode · Esc cancel · Ctrl+Q quit)",
        "input (Enter kirim · Tab mode · Esc batal · Ctrl+Q keluar)",
    ),
    ("tools", "tool"),
    (
        "Tab switches plan/build; plan hides the write tools.",
        "Tab mengganti spark/inferno; spark menyembunyikan tool tulis.",
    ),
    (
        "Type a prompt below and press Enter.",
        "Ketik prompt di bawah dan tekan Enter.",
    ),
    ("Redraw", "Gambar ulang"),
    ("session", "sesi"),
    ("session ", "sesi    "),
    ("model   ", "model   "),
    ("mode    ", "mode    "),
    ("cwd     ", "cwd     "),
    ("read  ", "baca  "),
    ("write ", "tulis "),
    ("shell ", "shell "),
    ("tool> {tool}", "tool> {tool}"),
    ("Turn finished: Completed", "Giliran selesai: Berhasil"),
    ("Turn finished: Cancelled", "Giliran selesai: Dibatalkan"),
    ("Turn finished: Error", "Giliran selesai: Kesalahan"),
    ("error", "kesalahan"),
    ("no model", "tidak ada model"),
    ("config error", "kesalahan konfigurasi"),
    ("mode", "mode"),
    ("ok", "ok"),
    ("err", "galat"),
    (
        "Ask for follow-up changes…  Type below and press Enter.",
        "Minta perubahan lanjutan…  Ketik di bawah dan tekan Enter.",
    ),
    ("Ask for follow-up changes…", "Minta perubahan lanjutan…"),
    ("＋ New task", "＋ Tugas baru"),
    ("New task", "Tugas baru"),
    ("Search sessions", "Cari sesi"),
    ("Active", "Aktif"),
    ("this computer", "komputer ini"),
    ("All changes", "Semua perubahan"),
    ("files", "berkas"),
    (
        "No changes yet. Writes and edits land here.",
        "Belum ada perubahan. Tulisan dan edit muncul di sini.",
    ),
    ("… more diff lines", "… baris diff lainnya"),
    (
        "No commands yet. run_command output lands here.",
        "Belum ada perintah. Output run_command muncul di sini.",
    ),
    ("running…", "berjalan…"),
    ("exit ok", "keluar ok"),
    ("failed", "gagal"),
    (
        "Press Refresh to list the workspace.",
        "Tekan Segarkan untuk menampilkan workspace.",
    ),
    ("Refresh", "Segarkan"),
    ("Search files", "Cari berkas"),
    ("Type a word and press Find.", "Ketik kata lalu tekan Cari."),
    ("Attach a file", "Lampirkan berkas"),
    ("Stop (Esc)", "Hentikan (Esc)"),
    ("Send (Enter)", "Kirim (Enter)"),
    ("Model (APATRACODE_MODEL)", "Model (APATRACODE_MODEL)"),
    (
        "Writes and commands always ask for approval",
        "Tulisan dan perintah selalu meminta persetujuan",
    ),
    ("Environment (read-only)", "Lingkungan (hanya baca)"),
    ("The engine could not start", "Engine tidak dapat dimulai"),
    (
        "Set APATRACODE_MODEL and restart Apatra.",
        "Atur APATRACODE_MODEL lalu jalankan ulang Apatra.",
    ),
    ("Ran", "Menjalankan"),
    ("steps", "langkah"),
    ("changed files", "berkas berubah"),
    ("tool result", "hasil tool"),
    ("Settings (Ctrl+,)", "Pengaturan (Ctrl+,)"),
    (
        "Toggle sidebar (Ctrl+B)",
        "Tampilkan/sembunyikan sidebar (Ctrl+B)",
    ),
    (
        "Toggle panel (Ctrl+Shift+B)",
        "Tampilkan/sembunyikan panel (Ctrl+Shift+B)",
    ),
    ("Reduce motion", "Kurangi animasi"),
    ("base URL", "URL dasar"),
    ("data dir", "folder data"),
    ("Local", "Lokal"),
    ("Edit", "Ubah"),
    ("Copy", "Salin"),
    ("Copied", "Disalin"),
    ("new", "baru"),
    ("you", "anda"),
    ("ai", "ai"),
    ("tool", "tool"),
    ("running", "berjalan"),
    ("idle", "diam"),
    ("cwd", "cwd"),
    ("model", "model"),
    (
        "Font: Spline Sans Mono (OFL) · letter spacing -0.25",
        "Font: Spline Sans Mono (OFL) · letter spacing -0.25",
    ),
    ("is not a directory", "bukan direktori"),
    ("cannot open", "tidak dapat membuka"),
    (
        "session/new returned no session_id",
        "session/new tidak mengembalikan session_id",
    ),
    (
        "session/latest returned no session_id",
        "session/latest tidak mengembalikan session_id",
    ),
    (
        "session/resume returned no session_id",
        "session/resume tidak mengembalikan session_id",
    ),
    ("context", "konteks"),
    ("changes", "perubahan"),
    ("ID", "ID"),
    ("Model IDs (comma separated)", "ID model (pisahkan koma)"),
    ("Make default", "Jadikan bawaan"),
    ("No models configured", "Belum ada model dikonfigurasi"),
    ("All projects", "Semua proyek"),
    ("Finished", "Selesai"),
    (
        "Models (id or id=contextWindow)",
        "Model (id atau id=konteks)",
    ),
    ("API format", "Format API"),
    (
        "Leave blank to keep existing key",
        "Kosongkan untuk mempertahankan kunci yang ada",
    ),
    ("Theme", "Tema"),
    ("Skills", "Skill"),
    (
        "Use: /skill <name> [message]",
        "Pakai: /skill <nama> [pesan]",
    ),
    (
        "Skills from .apatracode/skills/<name>/SKILL.md; use /skill <name>.",
        "Skill dari .apatracode/skills/<name>/SKILL.md; pakai /skill <nama>.",
    ),
    ("Use skill", "Pakai skill"),
    ("No skills found", "Tidak ada skill"),
    (
        "Run /init yes to create AGENTS.md",
        "Jalankan /init yes untuk membuat AGENTS.md",
    ),
    ("AGENTS.md created", "AGENTS.md dibuat"),
    ("AGENTS.md already exists", "AGENTS.md sudah ada"),
    ("Autocompact default", "Autocompact bawaan"),
    ("Autocompact threshold set", "Ambang autocompact diatur"),
    (
        "Autocompact usage: /autocompact <tokens|default>",
        "Pakai: /autocompact <token|default>",
    ),
    (
        "Context: {} / {} tokens (estimated), {} messages",
        "Konteks: {} / {} token (perkiraan), {} pesan",
    ),
    (
        "Plan mode enabled; plan skill inserted",
        "Mode Spark aktif; skill plan disisipkan",
    ),
    (
        "Goal tracking is not available yet",
        "Pelacakan goal belum tersedia",
    ),
    ("Unknown command", "Perintah tidak dikenal"),
    ("Skill is disabled", "Skill nonaktif"),
    ("Session is not ready", "Sesi belum siap"),
    ("Tokens", "Token"),
    ("Autocompact", "Autocompact"),
    ("Doctor", "Dokter"),
    ("tokens", "token"),
    ("messages", "pesan"),
    ("estimated", "perkiraan"),
    ("Search skills", "Cari skill"),
    ("All", "Semua"),
    ("Bundled", "Bawaan"),
    ("User", "Pengguna"),
    ("Workspace", "Workspace"),
    ("Extra", "Tambahan"),
    ("Preview", "Pratinjau"),
    ("Select all", "Pilih semua"),
    ("Clear", "Bersihkan"),
    ("selected", "dipilih"),
    ("Enable selected", "Aktifkan dipilih"),
    ("Disable selected", "Nonaktifkan dipilih"),
    ("Delete selected", "Hapus dipilih"),
    ("Edit skill", "Ubah skill"),
    ("Delete skill", "Hapus skill"),
    ("Delete selected skills?", "Hapus skill terpilih?"),
    (
        "This removes the skill from disk.",
        "Ini menghapus skill dari disk.",
    ),
    ("Model fallback", "Fallback model"),
    ("Provider logs", "Log provider"),
    ("Request log", "Log permintaan"),
    ("Log file", "Log"),
    ("Pause logging", "Jeda log"),
    ("Include bodies", "Sertakan isi"),
    ("Keep on device", "Simpan di perangkat"),
    ("Clear log", "Bersihkan log"),
    ("Copy log", "Salin log"),
    ("No log entries", "Tidak ada entri log"),
    ("Save log settings", "Simpan pengaturan log"),
    ("Thinking", "Thinking"),
    ("Input", "Masukan"),
    ("Output", "Keluaran"),
    ("Cached", "Cache"),
    ("Cost", "Biaya"),
    ("Summary", "Ringkasan"),
    ("Context breakdown", "Rincian konteks"),
    ("Max entries", "Entri maksimum"),
    ("Verification", "Verifikasi"),
    ("passed", "lulus"),
    ("Question", "Pertanyaan"),
    ("auto answer", "jawaban otomatis"),
    ("Todos", "Todo"),
    ("No todos", "Tidak ada todo"),
    (
        "1-9 choose · Enter recommended · Esc skip",
        "1-9 pilih · Enter rekomendasi · Esc lewati",
    ),
    ("recommended", "rekomendasi"),
    ("Skip", "Lewati"),
    ("Queued", "Masuk antrean"),
    ("Approve", "Setujui"),
    ("needs approval", "butuh persetujuan"),
    ("Import", "Impor"),
    ("Import MCP", "Impor MCP"),
    ("Paste MCP JSON or CLI…", "Tempel JSON MCP atau CLI…"),
    ("Sign in", "Masuk"),
    (
        "Complete sign-in in your browser then reconnect.",
        "Selesaikan sign-in di browser lalu sambung ulang.",
    ),
    ("Goal", "Goal"),
    ("Goal set", "Goal diatur"),
    ("Goal cleared", "Goal dihapus"),
    (
        "Use: /goal <goal> | <check command> [| max=N]",
        "Pakai: /goal <tujuan> | <perintah cek> [| max=N]",
    ),
    ("Status", "Status"),
    ("Proxy", "Proksi"),
    ("Save proxy", "Simpan proksi"),
    ("Fallback chain", "Rantai cadangan"),
    (
        "Tried in order when the main model fails (max 4).",
        "Dicoba berurutan saat model utama gagal (maks 4).",
    ),
    ("Choose provider", "Pilih penyedia"),
    ("Model", "Model"),
    ("Add fallback", "Tambah cadangan"),
    ("Save fallback", "Simpan cadangan"),
    ("Inherit", "Warisi"),
    ("Off", "Mati"),
    ("Low", "Rendah"),
    ("Medium", "Sedang"),
    ("High", "Tinggi"),
    ("Save thinking", "Simpan thinking"),
    ("Per-model thinking", "Thinking per model"),
    ("Set", "Atur"),
    ("Key pools", "Kumpulan kunci"),
    (
        "Stored keys are never shown. Entries rotate on auth or rate-limit errors.",
        "Kunci tersimpan tidak pernah ditampilkan. Entri bergantian saat error autentikasi atau batas laju.",
    ),
    ("Disable", "Nonaktifkan"),
    ("Enable", "Aktifkan"),
    ("Provider", "Penyedia"),
    ("Key name", "Nama kunci"),
    ("Secret key", "Kunci rahasia"),
    ("Add key", "Tambah kunci"),
    ("Include headers (redacted)", "Sertakan header (disunting)"),
    (
        "Provider, key name and key value are required",
        "Penyedia, nama kunci dan nilai kunci wajib diisi",
    ),
    ("Agent", "Agen"),
    ("default", "bawaan"),
    ("Memory", "Memori"),
    ("Filter memory", "Saring memori"),
    ("All folders", "Semua folder"),
    ("trigger", "pemicu"),
    ("Editing", "Mengubah"),
    ("Folder", "Folder"),
    ("Trigger only", "Hanya pemicu"),
    ("Memory text", "Teks memori"),
    ("Keywords", "Kata kunci"),
    ("Save memory", "Simpan memori"),
    ("Memory saved", "Memori disimpan"),
    ("Default agent", "Agen bawaan"),
    ("Send now", "Kirim sekarang"),
];

static CURRENT: AtomicU8 = AtomicU8::new(0);

pub fn set_language(language: Language) {
    CURRENT.store(
        match language {
            Language::En => 0,
            Language::Id => 1,
        },
        Ordering::Relaxed,
    );
}

pub fn language() -> Language {
    if CURRENT.load(Ordering::Relaxed) == 1 {
        Language::Id
    } else {
        Language::En
    }
}

pub fn translate(language: Language, key: &str) -> String {
    if language == Language::En {
        return key.to_string();
    }
    ENTRIES
        .iter()
        .find(|(english, _)| *english == key)
        .map(|(_, indonesian)| (*indonesian).to_string())
        .unwrap_or_else(|| key.to_string())
}

/// Translates `key` using the active language.
pub fn t(key: &str) -> String {
    translate(language(), key)
}

pub fn from_config_language(language: apatracode_config::Language) -> Language {
    match language {
        apatracode_config::Language::En => Language::En,
        apatracode_config::Language::Id => Language::Id,
    }
}
