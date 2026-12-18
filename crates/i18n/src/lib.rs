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
