// Uso de cuentas: baúl local de sesiones de Claude y ChatGPT (Codex) con su uso
// (ventanas de 5 horas y 7 días), en un widget de escritorio.
//
// - «Añadir sesión» lanza el inicio de sesión oficial de cada proveedor en una
//   carpeta propia (sesiones\<id>\, junto al .exe):
//     Claude:  `claude auth login --claudeai` con CLAUDE_CONFIG_DIR → enlace y
//              el código que da la página se pega en el widget.
//     ChatGPT: `codex login --device-auth` con CODEX_HOME → enlace y un código
//              que se escribe en la página; la sesión se activa sola.
//   Las credenciales las escribe el propio programa del proveedor en esa
//   carpeta; el widget solo lee el token para preguntar el uso.
// - Uso: Claude → GET api.anthropic.com/api/oauth/usage; Codex → `codex
//   app-server` (account/rateLimits/read). Cada sesión solo habla con su
//   proveedor.
// - Se actualiza cada `intervalo_seg` (120 por defecto); las cuentas atrás
//   avanzan en local. Configuración en uso-widget.json, junto al .exe.
#![windows_subsystem = "windows"]

use eframe::egui::{
    self, Color32, CornerRadius, Margin, Pos2, RichText, Sense, Stroke, Vec2, ViewportCommand,
    WindowLevel,
};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const ANCHO: f32 = 360.0;
const ALTO_MAX_LISTA: f32 = 620.0;
const CLAVE_ARRANQUE: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
const NOMBRE_ARRANQUE: &str = "UsoWidget";
const URL_USO_CLAUDE: &str = "https://api.anthropic.com/api/oauth/usage";

// Dos paletas: oscura (para fondos oscuros) y clara (para fondos blancos). El
// tema activo lo marca CLARO; aplicar_tema() lo cambia junto con los de egui.
static CLARO: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
fn claro() -> bool { CLARO.load(std::sync::atomic::Ordering::Relaxed) }
fn color(oscuro: (u8, u8, u8), claro_: (u8, u8, u8)) -> Color32 {
    let (r, g, b) = if claro() { claro_ } else { oscuro };
    Color32::from_rgb(r, g, b)
}
fn fondo() -> Color32 { color((16, 20, 27), (250, 251, 253)) }
fn borde() -> Color32 { color((48, 56, 70), (196, 202, 212)) }
fn tenue() -> Color32 { color((150, 158, 168), (88, 96, 108)) }
fn texto() -> Color32 { color((235, 240, 245), (22, 27, 34)) }
fn pista() -> Color32 { color((52, 60, 72), (220, 225, 232)) }
fn verde() -> Color32 { color((63, 185, 80), (26, 127, 55)) }
fn amarillo() -> Color32 { color((235, 200, 40), (160, 120, 0)) }
fn neutro() -> Color32 { color((110, 140, 175), (90, 115, 150)) }
fn rojo() -> Color32 { color((248, 81, 73), (207, 34, 46)) }
fn azul() -> Color32 { color((88, 166, 255), (9, 105, 218)) }
const CLAUDE: Color32 = Color32::from_rgb(217, 119, 87);
const CHATGPT: Color32 = Color32::from_rgb(16, 163, 127);

// ---------------------------------------------------------------- configuración

#[derive(Clone, Copy, PartialEq, Debug)]
enum Proveedor {
    Claude,
    Codex,
}

impl Proveedor {
    fn clave(self) -> &'static str {
        match self {
            Proveedor::Claude => "claude",
            Proveedor::Codex => "codex",
        }
    }
    fn nombre(self) -> &'static str {
        match self {
            Proveedor::Claude => "Claude",
            Proveedor::Codex => "ChatGPT",
        }
    }
    fn color(self) -> Color32 {
        match self {
            Proveedor::Claude => CLAUDE,
            Proveedor::Codex => CHATGPT,
        }
    }
    fn desde(s: &str) -> Option<Self> {
        match s {
            "claude" => Some(Proveedor::Claude),
            "codex" => Some(Proveedor::Codex),
            _ => None,
        }
    }
}

#[derive(Clone)]
struct Sesion {
    id: String,
    proveedor: Proveedor,
    etiqueta: String,
    email: String,
    plan: String,
    oculta: bool,
}

struct Config {
    sesiones: Vec<Sesion>,
    intervalo_seg: u64,
    siempre_encima: bool,
    compacta: bool,
    solo_5h: bool, // ocultar la ventana de 7 días
    opacidad: u8, // % del fondo (el texto siempre se ve entero)
    tema: String, // "oscuro" | "claro" | "auto" (el de Windows)
    pos: Option<Pos2>,
}

fn carpeta_base() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf))
        .unwrap_or_else(|| PathBuf::from("."))
}

fn ruta_config() -> PathBuf {
    carpeta_base().join("uso-widget.json")
}

fn carpeta_sesion(id: &str) -> PathBuf {
    carpeta_base().join("sesiones").join(id)
}

impl Config {
    fn cargar() -> Self {
        let texto = std::fs::read_to_string(ruta_config()).ok();
        let existe = texto.is_some();
        // El Bloc de notas o PowerShell pueden guardar con BOM: se quita antes de leer.
        let v: Value = texto
            .and_then(|t| serde_json::from_str(t.trim_start_matches('\u{feff}')).ok())
            .unwrap_or(Value::Null);
        let sesiones = v["sesiones"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|s| {
                        Some(Sesion {
                            id: s["id"].as_str()?.to_string(),
                            proveedor: Proveedor::desde(s["proveedor"].as_str()?)?,
                            etiqueta: s["etiqueta"].as_str().unwrap_or("").to_string(),
                            email: s["email"].as_str().unwrap_or("").to_string(),
                            plan: s["plan"].as_str().unwrap_or("").to_string(),
                            oculta: s["oculta"].as_bool().unwrap_or(false),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        let c = Config {
            sesiones,
            intervalo_seg: v["intervalo_seg"].as_u64().unwrap_or(120).clamp(30, 3600),
            siempre_encima: v["siempre_encima"].as_bool().unwrap_or(true),
            compacta: v["compacta"].as_bool().unwrap_or(false),
            solo_5h: v["solo_5h"].as_bool().unwrap_or(false),
            opacidad: v["opacidad"].as_u64().unwrap_or(50).clamp(20, 100) as u8,
            tema: match v["tema"].as_str() { Some("claro") => "claro", Some("auto") => "auto", _ => "oscuro" }.to_string(),
            pos: match (v["x"].as_f64(), v["y"].as_f64()) {
                (Some(x), Some(y)) => Some(Pos2::new(x as f32, y as f32)),
                _ => None,
            },
        };
        // Primera vez, o la versión de servidores: se pasa al formato nuevo.
        // Un archivo mal escrito (v nulo) no se pisa.
        if !existe || (v.is_object() && !v["sesiones"].is_array()) {
            c.guardar();
        }
        c
    }

    fn guardar(&self) {
        let sesiones: Vec<Value> = self
            .sesiones
            .iter()
            .map(|s| {
                json!({ "id": s.id, "proveedor": s.proveedor.clave(), "etiqueta": s.etiqueta,
                        "email": s.email, "plan": s.plan, "oculta": s.oculta })
            })
            .collect();
        let mut v = json!({
            "sesiones": sesiones,
            "intervalo_seg": self.intervalo_seg,
            "siempre_encima": self.siempre_encima,
            "compacta": self.compacta,
            "solo_5h": self.solo_5h,
            "opacidad": self.opacidad,
            "tema": self.tema,
        });
        if let Some(p) = self.pos {
            v["x"] = json!(p.x.round());
            v["y"] = json!(p.y.round());
        }
        let _ = std::fs::write(ruta_config(), serde_json::to_string_pretty(&v).unwrap_or_default());
    }
}

// ---------------------------------------------------------------- programas

fn sin_consola(cmd: &mut Command) -> &mut Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    cmd
}

/// Busca claude.exe / codex.exe: PATH, los accesos de winget y sus paquetes.
fn buscar_programa(nombre: &str) -> Option<PathBuf> {
    // Primero la copia junto al widget (app\codex\codex.exe).
    let mut dirs: Vec<PathBuf> = vec![carpeta_base().join(nombre)];
    dirs.extend(std::env::var_os("PATH").map(|p| std::env::split_paths(&p).collect::<Vec<_>>()).unwrap_or_default());
    let local = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
    if let Some(l) = &local {
        dirs.push(l.join(r"Microsoft\WinGet\Links"));
        dirs.push(l.join(r"Programs\codex"));
    }
    if let Some(u) = std::env::var_os("USERPROFILE").map(PathBuf::from) {
        dirs.push(u.join(r".local\bin"));
    }
    for d in &dirs {
        let p = d.join(format!("{nombre}.exe"));
        if p.is_file() {
            return Some(p);
        }
    }
    // Paquetes de winget sin acceso en Links: ...\Packages\<Id>_...\<nombre>*.exe
    let paquetes = local?.join(r"Microsoft\WinGet\Packages");
    for p in std::fs::read_dir(paquetes).ok()?.flatten() {
        let n = p.file_name().to_string_lossy().to_lowercase();
        if !n.contains(nombre) {
            continue;
        }
        for f in std::fs::read_dir(p.path()).into_iter().flatten().flatten() {
            let fname = f.file_name().to_string_lossy().to_lowercase();
            if fname.starts_with(nombre) && fname.ends_with(".exe") {
                return Some(f.path());
            }
        }
    }
    None
}

/// Procesos de inicio de sesión vivos: se cierran con el widget.
static HIJOS: Mutex<Vec<u32>> = Mutex::new(Vec::new());

fn cerrar_hijos() {
    for pid in HIJOS.lock().unwrap().drain(..) {
        let _ = sin_consola(Command::new("taskkill").args(["/F", "/T", "/PID", &pid.to_string()])).status();
    }
}

/// Lanza un proceso y junta su salida (stdout y stderr) en un texto compartido.
fn lanzar_con_salida(cmd: &mut Command) -> Result<(Child, Arc<Mutex<String>>), String> {
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    sin_consola(cmd);
    let mut hijo = cmd.spawn().map_err(|e| format!("no se pudo lanzar: {e}"))?;
    HIJOS.lock().unwrap().push(hijo.id());
    let salida = Arc::new(Mutex::new(String::new()));
    let flujos: Vec<Box<dyn Read + Send>> = [
        hijo.stdout.take().map(|s| Box::new(s) as Box<dyn Read + Send>),
        hijo.stderr.take().map(|s| Box::new(s) as Box<dyn Read + Send>),
    ]
    .into_iter()
    .flatten()
    .collect();
    for mut f in flujos {
        let s = salida.clone();
        std::thread::spawn(move || {
            let mut buf = [0u8; 4096];
            while let Ok(n) = f.read(&mut buf) {
                if n == 0 {
                    break;
                }
                s.lock().unwrap().push_str(&String::from_utf8_lossy(&buf[..n]));
            }
        });
    }
    Ok((hijo, salida))
}

/// Quita las secuencias de control de terminal (colores, enlaces OSC 8...).
fn quitar_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        if c != '\u{1b}' {
            out.push(c);
            continue;
        }
        match it.next() {
            Some('[') => {
                for d in it.by_ref() {
                    if ('@'..='~').contains(&d) {
                        break;
                    }
                }
            }
            Some(']') => {
                while let Some(d) = it.next() {
                    if d == '\u{7}' {
                        break;
                    }
                    if d == '\u{1b}' {
                        it.next();
                        break;
                    }
                }
            }
            _ => {}
        }
    }
    out
}

/// Primera dirección https:// del texto que contiene `filtro`.
fn buscar_url(texto: &str, filtro: &str) -> Option<String> {
    texto
        .split_whitespace()
        .filter_map(|p| p.find("https://").map(|i| &p[i..]))
        .map(|p| p.trim_end_matches(['.', ',', ')', ']', '>', '"', '\'']))
        .find(|p| p.contains(filtro))
        .map(String::from)
}

/// Código de dispositivo de Codex: ABCD-EFGH (4 + 4 a 6), solo en su línea.
fn es_codigo_dispositivo(l: &str) -> bool {
    let l = l.trim();
    let Some((a, b)) = l.split_once('-') else { return false };
    let ok = |x: &str| x.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit());
    a.len() == 4 && (4..=6).contains(&b.len()) && ok(a) && ok(b)
}

fn ultima_linea(salida: &Arc<Mutex<String>>) -> String {
    let t = quitar_ansi(&salida.lock().unwrap());
    t.lines().map(str::trim).filter(|l| !l.is_empty()).last().unwrap_or("sin salida").chars().take(160).collect()
}

fn esperar_fin(hijo: &mut Child, max: Duration) -> Option<std::process::ExitStatus> {
    let fin = Instant::now() + max;
    loop {
        if let Ok(Some(st)) = hijo.try_wait() {
            return Some(st);
        }
        if Instant::now() > fin {
            let _ = hijo.kill();
            let _ = hijo.wait();
            return None;
        }
        std::thread::sleep(Duration::from_millis(150));
    }
}

// ---------------------------------------------------------------- uso

#[derive(Clone)]
struct Limite {
    corto: String,
    pct: Option<f64>,
    reinicia: Option<i64>,
    agotado: bool,
}

#[derive(Default, Clone)]
struct Uso {
    limites: Vec<Limite>,
    email: Option<String>,
    plan: Option<String>,
}

fn ahora_seg() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

fn dias_desde_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = (if y >= 0 { y } else { y - 399 }) / 400;
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// "2026-12-12T15:00:00.123+00:00" (o con Z) → segundos desde 1970.
fn iso_a_epoch(s: &str) -> Option<i64> {
    let n = |a: usize, z: usize| s.get(a..z)?.parse::<i64>().ok();
    let (y, mo, d, h, mi, se) = (n(0, 4)?, n(5, 7)?, n(8, 10)?, n(11, 13)?, n(14, 16)?, n(17, 19)?);
    let resto = s.get(19..)?.trim_start_matches(|c: char| c == '.' || c.is_ascii_digit());
    let off = if resto.is_empty() || resto.starts_with('Z') {
        0
    } else {
        let signo = if resto.starts_with('-') { -1 } else { 1 };
        let hh = resto.get(1..3)?.parse::<i64>().ok()?;
        let mm = resto.get(4..6).and_then(|x| x.parse::<i64>().ok()).unwrap_or(0);
        signo * (hh * 3600 + mm * 60)
    };
    Some(dias_desde_civil(y, mo, d) * 86_400 + h * 3600 + mi * 60 + se - off)
}

fn leer_json(ruta: &Path) -> Option<Value> {
    let t = std::fs::read_to_string(ruta).ok()?;
    serde_json::from_str(t.trim_start_matches('\u{feff}')).ok()
}

/// Token vigente de una sesión de Claude (con un minuto de margen).
fn token_claude(dir: &Path) -> Option<String> {
    let v = leer_json(&dir.join(".credentials.json"))?;
    let o = &v["claudeAiOauth"];
    let t = o["accessToken"].as_str().filter(|t| !t.is_empty())?;
    if let Some(exp) = o["expiresAt"].as_i64() {
        if exp < (ahora_seg() + 60) * 1000 {
            return None;
        }
    }
    Some(t.to_string())
}

fn hay_credencial_claude(dir: &Path) -> bool {
    leer_json(&dir.join(".credentials.json"))
        .map(|v| v["claudeAiOauth"]["accessToken"].as_str().is_some_and(|t| !t.is_empty()))
        .unwrap_or(false)
}

/// `claude auth status` de esa carpeta: correo y plan (y de paso renueva el token si puede).
fn estado_claude(bin: &Path, dir: &Path) -> (String, String) {
    let mut cmd = Command::new(bin);
    cmd.args(["auth", "status"]).env("CLAUDE_CONFIG_DIR", dir).stdin(Stdio::null());
    let Ok((mut hijo, salida)) = lanzar_con_salida(&mut cmd) else { return Default::default() };
    esperar_fin(&mut hijo, Duration::from_secs(40));
    std::thread::sleep(Duration::from_millis(100));
    let t = quitar_ansi(&salida.lock().unwrap());
    let v: Value = t
        .find('{')
        .and_then(|i| t.rfind('}').map(|j| (i, j)))
        .and_then(|(i, j)| serde_json::from_str(&t[i..=j]).ok())
        .unwrap_or(Value::Null);
    (
        v["email"].as_str().unwrap_or("").to_string(),
        v["subscriptionType"].as_str().unwrap_or("").to_string(),
    )
}

fn limites_claude(v: &Value) -> Vec<Limite> {
    [("five_hour", "5 h"), ("seven_day", "7 d")]
        .iter()
        .filter_map(|(tipo, corto)| {
            let l = v.get(*tipo).filter(|l| l.is_object())?;
            let pct = l["utilization"].as_f64();
            Some(Limite {
                corto: corto.to_string(),
                pct,
                reinicia: l["resets_at"].as_str().and_then(iso_a_epoch),
                agotado: pct.is_some_and(|p| p >= 100.0),
            })
        })
        .collect()
}

enum FalloUso {
    Pausa(String), // 429: no volver a preguntar en un rato
    Otro(String),
}

fn uso_claude(agente: &ureq::Agent, bin: Option<&Path>, dir: &Path) -> Result<Uso, FalloUso> {
    let pedir = |tok: &str| -> Result<Value, ureq::Error> {
        let mut r = agente
            .get(URL_USO_CLAUDE)
            .header("Authorization", &format!("Bearer {tok}"))
            .header("anthropic-beta", "oauth-2025-04-20")
            .header("User-Agent", "claude-code/2.1.34")
            .header("Accept", "application/json")
            .call()?;
        let t = r.body_mut().read_to_string()?;
        Ok(serde_json::from_str(&t).unwrap_or(Value::Null))
    };
    let renovar = || {
        if let Some(b) = bin {
            estado_claude(b, dir);
        }
        token_claude(dir)
    };
    if !hay_credencial_claude(dir) {
        return Err(FalloUso::Otro("sin sesión: vuelve a añadirla".into()));
    }
    let tok = token_claude(dir).or_else(renovar).ok_or_else(|| FalloUso::Otro("sesión caducada: vuelve a añadirla".into()))?;
    let v = match pedir(&tok) {
        Ok(v) => v,
        Err(ureq::Error::StatusCode(401)) => {
            let nuevo = renovar().filter(|n| n != &tok).ok_or_else(|| FalloUso::Otro("la sesión ya no vale (401): vuelve a añadirla".into()))?;
            pedir(&nuevo).map_err(|e| FalloUso::Otro(e.to_string()))?
        }
        Err(ureq::Error::StatusCode(429)) => return Err(FalloUso::Pausa("demasiadas consultas (429); se reintenta en 10 min".into())),
        Err(ureq::Error::StatusCode(c)) => return Err(FalloUso::Otro(format!("Anthropic respondió {c}"))),
        Err(e) => return Err(FalloUso::Otro(e.to_string())),
    };
    Ok(Uso { limites: limites_claude(&v), ..Default::default() })
}

fn limites_codex(rl: &Value) -> Vec<Limite> {
    let agotado_tipo = rl["rateLimitReachedType"].as_str().is_some_and(|s| !s.is_empty());
    [("primary", "5 h"), ("secondary", "7 d")]
        .iter()
        .filter_map(|(k, defecto)| {
            let l = rl.get(*k).filter(|l| l.is_object())?;
            let corto = match l["windowDurationMins"].as_i64() {
                Some(m) if m <= 360 => format!("{} h", (m + 59) / 60),
                Some(m) if m >= 1440 => format!("{} d", m / 1440),
                Some(m) => format!("{} h", m / 60),
                None => defecto.to_string(),
            };
            let pct = l["usedPercent"].as_f64();
            Some(Limite {
                corto,
                pct,
                reinicia: l["resetsAt"].as_i64(),
                agotado: pct.is_some_and(|p| p >= 100.0) || (agotado_tipo && pct.is_some_and(|p| p >= 99.0)),
            })
        })
        .collect()
}

/// Pregunta a `codex app-server` (JSON-RPC por stdin/stdout) la cuenta y su uso.
fn uso_codex(bin: &Path, dir: &Path) -> Result<Uso, String> {
    if !dir.join("auth.json").is_file() {
        return Err("sin sesión: vuelve a añadirla".into());
    }
    let mut cmd = Command::new(bin);
    cmd.arg("app-server").env("CODEX_HOME", dir).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
    sin_consola(&mut cmd);
    let mut hijo = cmd.spawn().map_err(|e| format!("no se pudo lanzar Codex: {e}"))?;
    let mut entrada = hijo.stdin.take().ok_or("sin stdin")?;
    let salida = hijo.stdout.take().ok_or("sin stdout")?;
    let (tx, rx) = mpsc::channel::<Value>();
    std::thread::spawn(move || {
        for l in BufReader::new(salida).lines() {
            let Ok(l) = l else { break };
            if let Ok(v) = serde_json::from_str::<Value>(&l) {
                if tx.send(v).is_err() {
                    break;
                }
            }
        }
    });
    let fin = Instant::now() + Duration::from_secs(30);
    let mut enviar = |v: Value| writeln!(entrada, "{v}").and_then(|_| entrada.flush());
    let esperar = |rx: &Receiver<Value>, ids: &[i64]| -> Result<HashMap<i64, Value>, String> {
        let mut r = HashMap::new();
        while r.len() < ids.len() {
            let quedan = fin.saturating_duration_since(Instant::now());
            let m = rx.recv_timeout(quedan).map_err(|_| "Codex no respondió a tiempo".to_string())?;
            let Some(id) = m["id"].as_i64().filter(|i| ids.contains(i)) else { continue };
            if let Some(e) = m.get("error").filter(|e| !e.is_null()) {
                return Err(e["message"].as_str().unwrap_or("error de Codex").to_string());
            }
            r.insert(id, m["result"].clone());
        }
        Ok(r)
    };
    let resultado = (|| {
        enviar(json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
            "capabilities": {}, "clientInfo": {"name": "uso-widget", "title": "Uso de cuentas", "version": "1.0.0"}}}))
        .map_err(|e| e.to_string())?;
        esperar(&rx, &[1])?;
        enviar(json!({"jsonrpc": "2.0", "method": "initialized", "params": {}})).map_err(|e| e.to_string())?;
        enviar(json!({"jsonrpc": "2.0", "id": 2, "method": "account/read", "params": {"refreshToken": false}})).map_err(|e| e.to_string())?;
        enviar(json!({"jsonrpc": "2.0", "id": 3, "method": "account/rateLimits/read", "params": {}})).map_err(|e| e.to_string())?;
        esperar(&rx, &[2, 3])
    })();
    let _ = hijo.kill();
    let _ = hijo.wait();
    let r = resultado?;
    let cuenta = &r[&2]["account"];
    let texto = |v: &Value| v.as_str().filter(|s| !s.is_empty()).map(String::from);
    Ok(Uso {
        limites: limites_codex(&r[&3]["rateLimits"]),
        email: texto(&cuenta["email"]),
        plan: texto(&cuenta["planType"]).or_else(|| texto(&cuenta["plan_type"])),
    })
}

#[derive(Default)]
struct Resultado {
    uso: Uso,
    ultimo_ok: Option<Instant>,
    error: Option<String>,
}

#[derive(Default)]
struct Estado {
    por_sesion: HashMap<String, Resultado>,
    cargando: bool,
}

fn lanzar_hilo_uso(
    sesiones: Arc<Mutex<Vec<Sesion>>>,
    intervalo: u64,
    estado: Arc<Mutex<Estado>>,
    ctx: egui::Context,
) -> Sender<()> {
    let (tx, rx) = mpsc::channel::<()>();
    std::thread::spawn(move || {
        let agente: ureq::Agent = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(20)))
            .http_status_as_error(true)
            .build()
            .into();
        let mut pausadas: HashMap<String, Instant> = HashMap::new();
        loop {
            let lista = sesiones.lock().unwrap().clone();
            estado.lock().unwrap().cargando = true;
            ctx.request_repaint();
            let (claude, codex) = (buscar_programa("claude"), buscar_programa("codex"));
            // Todas a la vez: una lenta no retrasa a las demás.
            let resultados: Vec<(String, Result<Uso, FalloUso>)> = std::thread::scope(|s| {
                let hilos: Vec<_> = lista
                    .iter()
                    .filter(|se| pausadas.get(&se.id).is_none_or(|t| Instant::now() > *t))
                    .map(|se| {
                        let (agente, claude, codex) = (&agente, claude.as_deref(), codex.as_deref());
                        s.spawn(move || {
                            let dir = carpeta_sesion(&se.id);
                            let r = match se.proveedor {
                                Proveedor::Claude => uso_claude(agente, claude, &dir),
                                Proveedor::Codex => match codex {
                                    Some(b) => uso_codex(b, &dir).map_err(FalloUso::Otro),
                                    None => Err(FalloUso::Otro("no encuentro Codex (codex.exe) en este PC".into())),
                                },
                            };
                            (se.id.clone(), r)
                        })
                    })
                    .collect();
                hilos.into_iter().filter_map(|h| h.join().ok()).collect()
            });
            {
                let mut e = estado.lock().unwrap();
                e.por_sesion.retain(|id, _| lista.iter().any(|s| &s.id == id));
                for (id, r) in resultados {
                    let entrada = e.por_sesion.entry(id.clone()).or_default();
                    match r {
                        Ok(u) => {
                            entrada.uso = u;
                            entrada.ultimo_ok = Some(Instant::now());
                            entrada.error = None;
                        }
                        Err(FalloUso::Pausa(m)) => {
                            pausadas.insert(id, Instant::now() + Duration::from_secs(600));
                            entrada.error = Some(m);
                        }
                        Err(FalloUso::Otro(m)) => entrada.error = Some(m),
                    }
                }
                e.cargando = false;
            }
            ctx.request_repaint();
            match rx.recv_timeout(Duration::from_secs(intervalo)) {
                Ok(()) | Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
        }
    });
    tx
}

// ---------------------------------------------------------------- añadir sesión

#[derive(Clone)]
enum Paso {
    Iniciando,
    Enlace { url: String, codigo: Option<String> },
    Comprobando,
    Listo { email: String, plan: String },
    Error(String),
}

enum Orden {
    Codigo(String),
    Cancelar,
}

struct Login {
    id: String,
    proveedor: Proveedor,
    etiqueta: String,
    paso: Arc<Mutex<Paso>>,
    ordenes: Sender<Orden>,
}

/// Arranca el inicio de sesión en un hilo; la interfaz mira `paso`.
fn empezar_login(proveedor: Proveedor, etiqueta: String, ctx: egui::Context) -> Login {
    let id = format!("s{}", SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0));
    let paso = Arc::new(Mutex::new(Paso::Iniciando));
    let (tx, rx) = mpsc::channel();
    let (p, dir) = (paso.clone(), carpeta_sesion(&id));
    std::thread::spawn(move || {
        let r = match proveedor {
            Proveedor::Claude => login_claude(&dir, &p, &rx, &ctx),
            Proveedor::Codex => login_codex(&dir, &p, &rx, &ctx),
        };
        match r {
            Ok(Some(listo)) => *p.lock().unwrap() = listo,
            Ok(None) => {
                let _ = std::fs::remove_dir_all(&dir); // cancelado: no queda nada
            }
            Err(m) => {
                let _ = std::fs::remove_dir_all(&dir);
                *p.lock().unwrap() = Paso::Error(m);
            }
        }
        ctx.request_repaint();
    });
    Login { id, proveedor, etiqueta, paso, ordenes: tx }
}

/// Espera a que la salida traiga lo que `buscar` encuentra (o cancelación / fin / 45 s).
fn esperar_en_salida<T>(
    hijo: &mut Child,
    salida: &Arc<Mutex<String>>,
    rx: &Receiver<Orden>,
    buscar: impl Fn(&str) -> Option<T>,
) -> Result<Option<T>, String> {
    let fin = Instant::now() + Duration::from_secs(45);
    loop {
        if let Some(t) = buscar(&quitar_ansi(&salida.lock().unwrap())) {
            return Ok(Some(t));
        }
        if matches!(rx.try_recv(), Ok(Orden::Cancelar) | Err(mpsc::TryRecvError::Disconnected)) {
            let _ = hijo.kill();
            return Ok(None);
        }
        if let Ok(Some(_)) = hijo.try_wait() {
            std::thread::sleep(Duration::from_millis(200));
            return buscar(&quitar_ansi(&salida.lock().unwrap()))
                .map(Some)
                .ok_or_else(|| format!("el programa terminó sin dar el enlace: {}", ultima_linea(salida)));
        }
        if Instant::now() > fin {
            let _ = hijo.kill();
            return Err(format!("no llegó el enlace: {}", ultima_linea(salida)));
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn login_claude(dir: &Path, paso: &Arc<Mutex<Paso>>, rx: &Receiver<Orden>, ctx: &egui::Context) -> Result<Option<Paso>, String> {
    let bin = buscar_programa("claude").ok_or("No encuentro Claude Code (claude.exe) en este PC.")?;
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let mut cmd = Command::new(&bin);
    cmd.args(["auth", "login", "--claudeai"])
        .env("CLAUDE_CONFIG_DIR", dir)
        // Sin abrir el navegador por su cuenta: el enlace lo abres tú donde quieras.
        .env("BROWSER", "none")
        .stdin(Stdio::piped());
    let (mut hijo, salida) = lanzar_con_salida(&mut cmd)?;
    let mut entrada = hijo.stdin.take();
    let Some(url) = esperar_en_salida(&mut hijo, &salida, rx, |t| buscar_url(t, "oauth"))? else { return Ok(None) };
    *paso.lock().unwrap() = Paso::Enlace { url, codigo: None };
    ctx.request_repaint();

    // El código pegado en el widget; o el programa termina solo si el navegador lo completa.
    let fin = Instant::now() + Duration::from_secs(10 * 60);
    loop {
        match rx.recv_timeout(Duration::from_millis(400)) {
            Ok(Orden::Codigo(c)) => {
                *paso.lock().unwrap() = Paso::Comprobando;
                ctx.request_repaint();
                if let Some(e) = entrada.as_mut() {
                    let _ = writeln!(e, "{}", c.trim()).and_then(|_| e.flush());
                }
                break;
            }
            Ok(Orden::Cancelar) | Err(RecvTimeoutError::Disconnected) => {
                let _ = hijo.kill();
                return Ok(None);
            }
            Err(RecvTimeoutError::Timeout) => {
                if let Ok(Some(_)) = hijo.try_wait() {
                    break;
                }
                if Instant::now() > fin {
                    let _ = hijo.kill();
                    return Err("pasaron 10 minutos sin código: vuelve a generar el enlace".into());
                }
            }
        }
    }
    drop(entrada);
    if esperar_fin(&mut hijo, Duration::from_secs(45)).is_none() && !hay_credencial_claude(dir) {
        return Err(format!("Claude no aceptó el código: {}", ultima_linea(&salida)));
    }
    if !hay_credencial_claude(dir) {
        return Err(format!("no quedó sesión: {}", ultima_linea(&salida)));
    }
    *paso.lock().unwrap() = Paso::Comprobando;
    ctx.request_repaint();
    let (email, plan) = estado_claude(&bin, dir);
    Ok(Some(Paso::Listo { email, plan }))
}

fn login_codex(dir: &Path, paso: &Arc<Mutex<Paso>>, rx: &Receiver<Orden>, ctx: &egui::Context) -> Result<Option<Paso>, String> {
    let bin = buscar_programa("codex").ok_or("No encuentro Codex (codex.exe) en este PC.")?;
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let mut cmd = Command::new(&bin);
    cmd.args(["login", "--device-auth"]).env("CODEX_HOME", dir).stdin(Stdio::null());
    let (mut hijo, salida) = lanzar_con_salida(&mut cmd)?;
    let buscar = |t: &str| {
        let url = buscar_url(t, "")?;
        let codigo = t.lines().find(|l| es_codigo_dispositivo(l))?.trim().to_string();
        Some((url, codigo))
    };
    let Some((url, codigo)) = esperar_en_salida(&mut hijo, &salida, rx, buscar)? else { return Ok(None) };
    *paso.lock().unwrap() = Paso::Enlace { url, codigo: Some(codigo) };
    ctx.request_repaint();

    // Se completa solo cuando escribes el código en la página (15 min como mucho).
    let fin = Instant::now() + Duration::from_secs(15 * 60);
    let estado = loop {
        match rx.recv_timeout(Duration::from_millis(500)) {
            Ok(Orden::Cancelar) | Err(RecvTimeoutError::Disconnected) => {
                let _ = hijo.kill();
                return Ok(None);
            }
            _ => {}
        }
        if let Ok(Some(st)) = hijo.try_wait() {
            break st;
        }
        if Instant::now() > fin {
            let _ = hijo.kill();
            return Err("pasaron 15 minutos: vuelve a generar el enlace".into());
        }
    };
    std::thread::sleep(Duration::from_millis(200));
    if !estado.success() || !dir.join("auth.json").is_file() {
        return Err(format!("Codex no completó el inicio de sesión: {}", ultima_linea(&salida)));
    }
    *paso.lock().unwrap() = Paso::Comprobando;
    ctx.request_repaint();
    let u = uso_codex(&bin, dir).unwrap_or_default();
    Ok(Some(Paso::Listo { email: u.email.unwrap_or_default(), plan: u.plan.unwrap_or_default() }))
}

// ---------------------------------------------------------------- Windows

fn arranque_activo() -> bool {
    sin_consola(Command::new("reg").args(["query", CLAVE_ARRANQUE, "/v", NOMBRE_ARRANQUE]))
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

fn poner_arranque(si: bool) {
    let mut cmd = Command::new("reg");
    if si {
        let exe = std::env::current_exe().map(|p| p.display().to_string()).unwrap_or_default();
        cmd.args(["add", CLAVE_ARRANQUE, "/v", NOMBRE_ARRANQUE, "/t", "REG_SZ", "/d", &format!("\"{exe}\""), "/f"]);
    } else {
        cmd.args(["delete", CLAVE_ARRANQUE, "/v", NOMBRE_ARRANQUE, "/f"]);
    }
    let _ = sin_consola(&mut cmd).status();
}

fn abrir(cosa: &str) {
    let _ = sin_consola(Command::new("rundll32").args(["url.dll,FileProtocolHandler", cosa])).spawn();
}

/// Copia al portapapeles de Windows. Directo (arboard): el de egui a veces
/// no llega si la ventana no tiene el foco. Devuelve si se pudo.
fn copiar(ctx: &egui::Context, texto: &str) -> bool {
    match arboard::Clipboard::new().and_then(|mut c| c.set_text(texto.to_string())) {
        Ok(()) => true,
        Err(_) => {
            ctx.copy_text(texto.to_string()); // segundo intento, por egui
            false
        }
    }
}

/// Lo que haya en el portapapeles, como texto.
fn pegar() -> Option<String> {
    arboard::Clipboard::new().ok()?.get_text().ok()
}

/// Cambia de paleta y ajusta los colores de egui (casillas, botones, campos) a juego.
fn aplicar_tema(ctx: &egui::Context, claro_: bool) {
    CLARO.store(claro_, std::sync::atomic::Ordering::Relaxed);
    let mut visual = if claro_ { egui::Visuals::light() } else { egui::Visuals::dark() };
    visual.override_text_color = Some(texto());
    for w in [&mut visual.widgets.noninteractive, &mut visual.widgets.inactive, &mut visual.widgets.hovered, &mut visual.widgets.active] {
        w.fg_stroke.color = texto();
    }
    visual.hyperlink_color = azul();
    ctx.set_visuals(visual);
    ctx.request_repaint();
}

/// Aspa dibujada a mano para cerrar la ventana.
fn boton_cerrar(ui: &mut egui::Ui) -> egui::Response {
    let (r, resp) = ui.allocate_exact_size(Vec2::new(18.0, 18.0), Sense::click());
    let color = if resp.hovered() { rojo() } else { tenue() };
    let c = r.center();
    let d = 4.5;
    ui.painter().line_segment([c + Vec2::new(-d, -d), c + Vec2::new(d, d)], Stroke::new(1.6, color));
    ui.painter().line_segment([c + Vec2::new(-d, d), c + Vec2::new(d, -d)], Stroke::new(1.6, color));
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

// ---------------------------------------------------------------- formato

fn falta(seg: i64) -> String {
    if seg <= 0 {
        return "reiniciando".into();
    }
    let (d, h, m) = (seg / 86_400, seg % 86_400 / 3600, seg % 3600 / 60);
    if d > 0 {
        format!("{d}d {h}h")
    } else if h > 0 {
        format!("{h}h {m:02}m")
    } else {
        format!("{} min", m.max(1))
    }
}

/// Color según el uso: verde desde el 50 %, amarillo desde el 70 % y rojo desde
/// el 94 % (o si el límite está agotado). Por debajo del 50 %, un tono neutro.
fn color_uso(pct: f64, agotado: bool) -> Color32 {
    if agotado || pct >= 94.0 {
        rojo()
    } else if pct >= 70.0 {
        amarillo()
    } else if pct >= 50.0 {
        verde()
    } else {
        neutro()
    }
}

fn hace(t: Option<Instant>) -> String {
    match t.map(|t| t.elapsed().as_secs() / 60) {
        Some(0) => "ahora".into(),
        Some(m) => format!("hace {m} min"),
        None => String::new(),
    }
}

/// Flecha circular dibujada a mano (la fuente por defecto no trae «⟳»).
fn boton_actualizar(ui: &mut egui::Ui) -> egui::Response {
    let (r, resp) = ui.allocate_exact_size(Vec2::new(18.0, 18.0), Sense::click());
    let color = if resp.hovered() { texto() } else { tenue() };
    let (c, radio) = (r.center(), 5.5);
    let punto = |grados: f32| {
        let a = grados.to_radians();
        Pos2::new(c.x + radio * a.cos(), c.y + radio * a.sin())
    };
    let arco: Vec<Pos2> = (0..=16).map(|i| punto(-60.0 + 290.0 * i as f32 / 16.0)).collect();
    ui.painter().add(egui::Shape::line(arco, Stroke::new(1.6, color)));
    let p = punto(-60.0);
    let punta = vec![p + Vec2::new(-1.0, -3.6), p + Vec2::new(3.4, 0.6), p + Vec2::new(-2.8, 1.8)];
    ui.painter().add(egui::Shape::convex_polygon(punta, color, Stroke::NONE));
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

fn enlace(ui: &mut egui::Ui, texto: &str) -> egui::Response {
    let r = ui.add(egui::Label::new(RichText::new(texto).size(11.0).color(azul())).sense(Sense::click()));
    r.on_hover_cursor(egui::CursorIcon::PointingHand)
}

fn barra(ui: &mut egui::Ui, ancho: f32, alto: f32, l: &Limite) {
    let (r, _) = ui.allocate_exact_size(Vec2::new(ancho, alto), Sense::hover());
    let radio = CornerRadius::same((alto / 2.0) as u8);
    ui.painter().rect_filled(r, radio, pista());
    if let Some(p) = l.pct {
        let mut lleno = r;
        lleno.set_width((r.width() * (p.clamp(0.0, 100.0) as f32) / 100.0).max(if p > 0.0 { 3.0 } else { 0.0 }));
        ui.painter().rect_filled(lleno, radio, color_uso(p, l.agotado));
    }
}

fn texto_pct(l: &Limite) -> (String, Color32) {
    (
        l.pct.map(|p| format!("{p:.0}%")).unwrap_or_else(|| "—".into()),
        l.pct.map(|p| color_uso(p, l.agotado)).unwrap_or(tenue()),
    )
}

fn punto_proveedor(ui: &mut egui::Ui, p: Proveedor) {
    let (punto, _) = ui.allocate_exact_size(Vec2::new(8.0, 8.0), Sense::hover());
    ui.painter().circle_filled(punto.center(), 4.0, p.color());
}

fn titulo_seccion(ui: &mut egui::Ui, t: &str) {
    ui.label(RichText::new(t).size(10.5).color(tenue()).strong());
}

fn separador(ui: &mut egui::Ui) {
    ui.add_space(4.0);
    let y = ui.cursor().top();
    ui.painter().hline(ui.max_rect().x_range(), y, Stroke::new(1.0, pista()));
    ui.add_space(6.0);
}

// ---------------------------------------------------------------- app

/// Lo que se pinta de una sesión: su configuración más lo último leído.
struct Fila {
    proveedor: Proveedor,
    nombre: String,
    detalle: String,
    limites: Vec<Limite>,
    error: Option<String>,
    leida: bool,
}

struct App {
    tema_aplicado: Option<bool>,
    cfg: Config,
    sesiones: Arc<Mutex<Vec<Sesion>>>,
    estado: Arc<Mutex<Estado>>,
    tx: Sender<()>,
    arranque: bool,
    alto_enviado: f32,
    pos_guardada_en: Instant,
    // Panel «Administrar»
    admin: bool,
    nuevo_proveedor: Proveedor,
    nueva_etiqueta: String,
    codigo: String,
    login: Option<Login>,
    aviso: String,
    quitar_pendiente: Option<(String, Instant)>,
    renombrar: Option<(String, String)>,
}

impl App {
    /// Tras tocar la lista de sesiones: al hilo, al disco y a actualizar ya.
    fn sesiones_cambiadas(&mut self) {
        *self.sesiones.lock().unwrap() = self.cfg.sesiones.clone();
        self.cfg.guardar();
        let _ = self.tx.send(());
    }

    fn filas(&self, todas: bool) -> Vec<(String, Fila)> {
        let e = self.estado.lock().unwrap();
        self.cfg
            .sesiones
            .iter()
            .filter(|s| todas || !s.oculta)
            .map(|s| {
                let r = e.por_sesion.get(&s.id);
                let email = if s.email.is_empty() { r.and_then(|r| r.uso.email.clone()).unwrap_or_default() } else { s.email.clone() };
                let plan = if s.plan.is_empty() { r.and_then(|r| r.uso.plan.clone()).unwrap_or_default() } else { s.plan.clone() };
                let nombre = if !s.etiqueta.is_empty() { s.etiqueta.clone() } else if !email.is_empty() { email.clone() } else { "(sin nombre)".into() };
                let detalle = [if s.etiqueta.is_empty() { String::new() } else { email }, plan]
                    .into_iter()
                    .filter(|x| !x.is_empty())
                    .collect::<Vec<_>>()
                    .join(" · ");
                (
                    s.id.clone(),
                    Fila {
                        proveedor: s.proveedor,
                        nombre,
                        detalle,
                        limites: r
                            .map(|r| r.uso.limites.iter().filter(|l| !self.cfg.solo_5h || l.corto == "5 h").cloned().collect())
                            .unwrap_or_default(),
                        error: r.and_then(|r| r.error.clone()),
                        leida: r.is_some_and(|r| r.ultimo_ok.is_some() || r.error.is_some()),
                    },
                )
            })
            .collect()
    }

    fn pintar_fila(ui: &mut egui::Ui, f: &Fila, ahora: i64) {
        ui.horizontal(|ui| {
            punto_proveedor(ui, f.proveedor);
            ui.label(RichText::new(f.proveedor.nombre()).size(11.0).color(tenue()));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if !f.detalle.is_empty() {
                    ui.add(egui::Label::new(RichText::new(&f.detalle).size(11.0).color(tenue())).truncate()).on_hover_text(&f.detalle);
                }
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    ui.add(egui::Label::new(RichText::new(&f.nombre).size(12.5).color(texto()).strong()).truncate())
                        .on_hover_text(&f.nombre);
                });
            });
        });
        if f.limites.is_empty() {
            let (t, c) = match (&f.error, f.leida) {
                (Some(e), _) => (format!("   × {e}"), rojo()),
                (None, true) => ("   sin datos de uso todavía".to_string(), tenue()),
                (None, false) => ("   cargando…".to_string(), tenue()),
            };
            ui.add(egui::Label::new(RichText::new(t).size(11.0).color(c)).truncate());
        }
        for l in &f.limites {
            ui.horizontal(|ui| {
                ui.add_space(12.0);
                ui.add_sized([22.0, 14.0], egui::Label::new(RichText::new(&l.corto).size(11.0).color(tenue())));
                barra(ui, 160.0, 8.0, l);
                let (pct, color) = texto_pct(l);
                ui.label(RichText::new(pct).size(11.5).color(color).strong());
                if let Some(t) = l.reinicia {
                    ui.label(RichText::new(format!("· queda {}", falta(t - ahora))).size(11.0).color(tenue()));
                }
            });
        }
        if let (Some(e), false) = (&f.error, f.limites.is_empty()) {
            ui.add(egui::Label::new(RichText::new(format!("   × {e} (datos anteriores)")).size(10.5).color(rojo())).truncate());
        }
    }

    /// Una línea por sesión: nombre y las dos barras pequeñas.
    fn pintar_compacta(ui: &mut egui::Ui, f: &Fila, ahora: i64) {
        let detalle = f
            .limites
            .iter()
            .map(|l| {
                let (pct, _) = texto_pct(l);
                let resto = l.reinicia.map(|t| format!(" · queda {}", falta(t - ahora))).unwrap_or_default();
                format!("{}: {pct}{resto}", l.corto)
            })
            .collect::<Vec<_>>()
            .join("\n");
        let fila = ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            punto_proveedor(ui, f.proveedor);
            // Nombre a la izquierda, en una columna fija para que las barras queden alineadas.
            ui.allocate_ui_with_layout(Vec2::new(118.0, 16.0), egui::Layout::left_to_right(egui::Align::Center), |ui| {
                ui.set_min_width(118.0);
                ui.add(egui::Label::new(RichText::new(&f.nombre).size(12.0).color(texto())).truncate());
            });
            if f.limites.is_empty() {
                let (t, c) = if f.error.is_some() { ("× sin datos", rojo()) } else { ("cargando…", tenue()) };
                ui.label(RichText::new(t).size(11.0).color(c));
            }
            for l in &f.limites {
                ui.label(RichText::new(l.corto.replace(' ', "")).size(10.5).color(tenue()));
                barra(ui, 40.0, 6.0, l);
                let (pct, color) = texto_pct(l);
                ui.add_sized([32.0, 16.0], egui::Label::new(RichText::new(pct).size(11.0).color(color).strong()));
            }
        });
        let error = f.error.as_ref().map(|e| format!("\n× {e}")).unwrap_or_default();
        fila.response.on_hover_text(format!(
            "{} ({})\n{}\n{detalle}{error}",
            f.nombre,
            f.proveedor.nombre(),
            f.detalle
        ));
    }

    fn vista_lista(&mut self, ui: &mut egui::Ui, ahora: i64) -> f32 {
        let filas = self.filas(false);
        let compacta = self.cfg.compacta;
        let (total, ocultas) = (self.cfg.sesiones.len(), self.cfg.sesiones.iter().filter(|s| s.oculta).count());
        let salida = egui::ScrollArea::vertical().max_height(ALTO_MAX_LISTA).show(ui, |ui| {
            if total == 0 {
                ui.label(RichText::new("Aún no hay sesiones.").size(11.5).color(texto()));
                if enlace(ui, "Añadir la primera sesión").clicked() {
                    self.admin = true;
                }
            } else if filas.is_empty() {
                ui.label(RichText::new(format!("Las {ocultas} sesiones están ocultas (Administrar).")).size(11.0).color(tenue()));
            }
            for (i, (_, f)) in filas.iter().enumerate() {
                if i > 0 {
                    ui.add_space(if compacta { 1.0 } else { 3.0 });
                    if !compacta {
                        let y = ui.cursor().top();
                        ui.painter().hline(ui.max_rect().x_range(), y, Stroke::new(1.0, pista()));
                        ui.add_space(4.0);
                    }
                }
                if compacta {
                    Self::pintar_compacta(ui, f, ahora);
                } else {
                    Self::pintar_fila(ui, f, ahora);
                }
            }
        });
        salida.content_size.y
    }

    fn vista_sesiones(&mut self, ui: &mut egui::Ui) {
        titulo_seccion(ui, "SESIONES");
        let filas = self.filas(true);
        if filas.is_empty() {
            ui.label(RichText::new("Ninguna todavía: añade la primera abajo.").size(11.0).color(tenue()));
        }
        let mut quitar: Option<String> = None;
        let mut guardar = false;
        for (id, f) in &filas {
            let Some(idx) = self.cfg.sesiones.iter().position(|s| &s.id == id) else { continue };
            ui.horizontal(|ui| {
                let mut ver = !self.cfg.sesiones[idx].oculta;
                if ui.checkbox(&mut ver, "").on_hover_text("Mostrarla en el widget").changed() {
                    self.cfg.sesiones[idx].oculta = !ver;
                    guardar = true;
                }
                punto_proveedor(ui, f.proveedor);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    // Confirmar en dos pasos; el segundo clic solo cuenta pasado medio
                    // segundo (un doble clic no quita nada) y la pregunta caduca a los 5 s.
                    match &self.quitar_pendiente {
                        Some((j, desde)) if j == id && desde.elapsed() < Duration::from_secs(5) => {
                            let desde = *desde;
                            if enlace(ui, "¿Seguro? Quitar").clicked() && desde.elapsed() > Duration::from_millis(600) {
                                quitar = Some(id.clone());
                            }
                            ui.ctx().request_repaint_after(Duration::from_secs(1));
                        }
                        _ => {
                            if enlace(ui, "Quitar").on_hover_text("Borra la sesión de este PC").clicked() {
                                self.quitar_pendiente = Some((id.clone(), Instant::now()));
                            }
                        }
                    }
                    if enlace(ui, "Nombre").on_hover_text("Cambiar el nombre que se muestra").clicked() {
                        self.renombrar = Some((id.clone(), self.cfg.sesiones[idx].etiqueta.clone()));
                    }
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        ui.add(egui::Label::new(RichText::new(&f.nombre).size(12.0).color(texto()).strong()).truncate());
                    });
                });
            });
            let linea = match &f.error {
                Some(e) => (format!("{} · × {e}", f.proveedor.nombre()), rojo()),
                None => (
                    [f.proveedor.nombre().to_string(), f.detalle.clone()].into_iter().filter(|x| !x.is_empty()).collect::<Vec<_>>().join(" · "),
                    tenue(),
                ),
            };
            ui.horizontal(|ui| {
                ui.add_space(28.0);
                ui.add(egui::Label::new(RichText::new(&linea.0).size(10.5).color(linea.1)).truncate()).on_hover_text(&linea.0);
            });
            if let Some((rid, texto)) = self.renombrar.as_mut().filter(|(r, _)| r == id) {
                let rid = rid.clone();
                let mut fin = None;
                ui.horizontal(|ui| {
                    ui.add_space(28.0);
                    let r = ui.add(egui::TextEdit::singleline(texto).desired_width(160.0).hint_text("vacío: el correo"));
                    if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) || ui.button("Guardar").clicked() {
                        fin = Some(true);
                    }
                    if ui.button("Cancelar").clicked() {
                        fin = Some(false);
                    }
                });
                match fin {
                    Some(true) => {
                        let nuevo = self.renombrar.take().map(|(_, t)| t.trim().to_string()).unwrap_or_default();
                        if let Some(s) = self.cfg.sesiones.iter_mut().find(|s| s.id == rid) {
                            s.etiqueta = nuevo;
                        }
                        guardar = true;
                    }
                    Some(false) => self.renombrar = None,
                    None => {}
                }
            }
            ui.add_space(2.0);
        }
        if let Some(id) = quitar {
            self.cfg.sesiones.retain(|s| s.id != id);
            let _ = std::fs::remove_dir_all(carpeta_sesion(&id));
            self.quitar_pendiente = None;
            self.aviso = "Sesión quitada de este PC.".into();
            guardar = true;
        }
        if guardar {
            self.sesiones_cambiadas();
        }
    }

    fn vista_anadir(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        titulo_seccion(ui, "AÑADIR SESIÓN");
        let paso = self.login.as_ref().map(|l| l.paso.lock().unwrap().clone());
        match paso {
            None => {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Proveedor").size(11.0).color(tenue()));
                    for p in [Proveedor::Claude, Proveedor::Codex] {
                        let t = if p == Proveedor::Codex { "ChatGPT (Codex)" } else { "Claude" };
                        ui.selectable_value(&mut self.nuevo_proveedor, p, RichText::new(t).color(texto()));
                    }
                });
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Nombre   ").size(11.0).color(tenue()));
                    ui.add(egui::TextEdit::singleline(&mut self.nueva_etiqueta).desired_width(200.0).hint_text("opcional; si no, el correo"));
                });
                if ui.button("Generar enlace").clicked() {
                    self.aviso.clear();
                    self.codigo.clear();
                    self.login = Some(empezar_login(self.nuevo_proveedor, self.nueva_etiqueta.trim().to_string(), ctx.clone()));
                }
            }
            Some(Paso::Iniciando) => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(RichText::new("Generando el enlace…").size(11.5).color(texto()));
                });
                if ui.button("Cancelar").clicked() {
                    self.cancelar_login();
                }
            }
            Some(Paso::Enlace { url, codigo }) => {
                let codex = codigo.is_some();
                ui.label(RichText::new("1. Abre el enlace e inicia sesión con la cuenta:").size(11.5).color(texto()));
                ui.horizontal(|ui| {
                    if ui.button("Abrir enlace").clicked() {
                        abrir(&url);
                    }
                    if ui.button("Copiar enlace").on_hover_text("Para pegarlo en otro navegador o perfil").clicked() {
                        self.aviso = if copiar(ctx, &url) { "Enlace copiado.".into() } else { "No se pudo copiar: usa «Abrir enlace».".into() };
                    }
                });
                if let Some(c) = codigo {
                    ui.label(RichText::new("2. Escribe este código en la página:").size(11.5).color(texto()));
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(&c).size(18.0).monospace().color(azul()).strong());
                        if ui.button("Copiar código").clicked() {
                            self.aviso = if copiar(ctx, &c) { "Código copiado.".into() } else { "No se pudo copiar: escríbelo a mano.".into() };
                        }
                    });
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(RichText::new("Esperando a que termines en la página…").size(11.0).color(tenue()));
                    });
                } else {
                    ui.label(RichText::new("2. Pega aquí el código que te da la página:").size(11.5).color(texto()));
                    ui.horizontal(|ui| {
                        let r = ui.add(egui::TextEdit::singleline(&mut self.codigo).desired_width(150.0).hint_text("código (Ctrl+V)"));
                        let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                        // El código de Claude es del tipo «xxxx#yyyy»: se pega entero, tal cual.
                        if ui.button("Pegar").on_hover_text("Pega lo que copiaste de la página").clicked() {
                            match pegar() {
                                Some(t) if !t.trim().is_empty() => { self.codigo = t.trim().to_string(); self.aviso.clear(); }
                                _ => self.aviso = "El portapapeles está vacío: copia el código en la página.".into(),
                            }
                        }
                        if (ui.button("Conectar").clicked() || enter) && !self.codigo.trim().is_empty() {
                            if let Some(l) = &self.login {
                                let _ = l.ordenes.send(Orden::Codigo(self.codigo.trim().to_string()));
                            }
                            self.codigo.clear();
                        }
                    });
                }
                let _ = codex;
                if ui.button("Cancelar").clicked() {
                    self.cancelar_login();
                }
            }
            Some(Paso::Comprobando) => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(RichText::new("Comprobando la sesión…").size(11.5).color(texto()));
                });
            }
            Some(Paso::Listo { email, plan }) => {
                if let Some(l) = self.login.take() {
                    let nombre = if l.etiqueta.is_empty() { email.clone() } else { l.etiqueta.clone() };
                    self.cfg.sesiones.push(Sesion { id: l.id, proveedor: l.proveedor, etiqueta: l.etiqueta, email, plan, oculta: false });
                    self.aviso = format!("✓ Añadida: {nombre}");
                    self.nueva_etiqueta.clear();
                    self.sesiones_cambiadas();
                }
            }
            Some(Paso::Error(m)) => {
                ui.add(egui::Label::new(RichText::new(format!("× {m}")).size(11.0).color(rojo())).wrap());
                ui.horizontal(|ui| {
                    if ui.button("Reintentar").clicked() {
                        let p = self.login.take().map(|l| (l.proveedor, l.etiqueta));
                        if let Some((p, e)) = p {
                            self.login = Some(empezar_login(p, e, ctx.clone()));
                        }
                    }
                    if ui.button("Cerrar").clicked() {
                        self.login = None;
                    }
                });
            }
        }
    }

    fn cancelar_login(&mut self) {
        if let Some(l) = self.login.take() {
            let _ = l.ordenes.send(Orden::Cancelar);
        }
        self.codigo.clear();
    }

    fn vista_admin(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) -> f32 {
        let salida = egui::ScrollArea::vertical().max_height(ALTO_MAX_LISTA).show(ui, |ui| {
            self.vista_sesiones(ui);
            separador(ui);
            self.vista_anadir(ui, ctx);
            if !self.aviso.is_empty() {
                ui.label(RichText::new(&self.aviso).size(11.0).color(if self.aviso.starts_with('✓') { verde() } else { tenue() }));
            }
            separador(ui);
            titulo_seccion(ui, "OPCIONES");
            if ui.checkbox(&mut self.cfg.compacta, RichText::new("Vista compacta (una línea por sesión)").color(texto())).changed() {
                self.cfg.guardar();
            }
            if ui.checkbox(&mut self.cfg.solo_5h, RichText::new("Solo la ventana de 5 horas (oculta la de 7 días)").color(texto())).changed() {
                self.cfg.guardar();
            }
            if ui.checkbox(&mut self.cfg.siempre_encima, RichText::new("Siempre encima").color(texto())).changed() {
                ctx.send_viewport_cmd(ViewportCommand::WindowLevel(if self.cfg.siempre_encima { WindowLevel::AlwaysOnTop } else { WindowLevel::Normal }));
                self.cfg.guardar();
            }
            if ui.checkbox(&mut self.arranque, RichText::new("Arrancar con Windows").color(texto())).changed() {
                poner_arranque(self.arranque);
                self.arranque = arranque_activo();
            }
            self.selector_tema(ui);
            ui.horizontal(|ui| {
                ui.label(RichText::new("Fondo").size(11.5).color(texto()));
                let r = ui.add(egui::Slider::new(&mut self.cfg.opacidad, 20..=100).suffix(" %"));
                if r.drag_stopped() || (r.changed() && !r.dragged()) {
                    self.cfg.guardar();
                }
            });
            ui.label(RichText::new(format!("Las sesiones se guardan en {}", carpeta_base().join("sesiones").display())).size(10.0).color(tenue()));
            ui.add_space(4.0);
            if ui.button("Listo").clicked() {
                self.admin = false;
                self.aviso.clear();
                self.quitar_pendiente = None;
                self.renombrar = None;
            }
        });
        salida.content_size.y
    }

    fn menu(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        if ui.button("Actualizar ahora").clicked() {
            let _ = self.tx.send(());
            ui.close();
        }
        if ui.button("Administrar…").clicked() {
            self.admin = true;
            ui.close();
        }
        if ui.checkbox(&mut self.cfg.compacta, RichText::new("Vista compacta").color(texto())).changed() {
            self.cfg.guardar();
        }
        if ui.checkbox(&mut self.cfg.solo_5h, RichText::new("Solo la ventana de 5 horas").color(texto())).changed() {
            self.cfg.guardar();
        }
        if ui.checkbox(&mut self.cfg.siempre_encima, RichText::new("Siempre encima").color(texto())).changed() {
            ctx.send_viewport_cmd(ViewportCommand::WindowLevel(if self.cfg.siempre_encima { WindowLevel::AlwaysOnTop } else { WindowLevel::Normal }));
            self.cfg.guardar();
        }
        ui.separator();
        self.selector_tema(ui);
        ui.separator();
        if ui.button("Salir").clicked() {
            ctx.send_viewport_cmd(ViewportCommand::Close);
        }
    }

    /// Tema: oscuro (sobre fondos oscuros), claro (sobre fondos blancos) o el de Windows.
    fn selector_tema(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label(RichText::new("Tema").size(11.5).color(texto()));
            let mut cambio = false;
            for (valor, nombre) in [("oscuro", "Oscuro"), ("claro", "Claro"), ("auto", "Auto")] {
                let r = ui.selectable_label(self.cfg.tema == valor, RichText::new(nombre).size(11.5));
                if r.on_hover_text(match valor {
                    "oscuro" => "Para cuando detrás hay un fondo oscuro",
                    "claro" => "Para cuando detrás hay un fondo blanco",
                    _ => "Sigue el modo claro u oscuro de Windows",
                }).clicked() && self.cfg.tema != valor {
                    self.cfg.tema = valor.to_string();
                    cambio = true;
                }
            }
            if cambio {
                self.tema_aplicado = None; // se aplica en el siguiente fotograma
                self.cfg.guardar();
                ui.ctx().request_repaint();
            }
        });
    }
}

impl Drop for App {
    fn drop(&mut self) {
        cerrar_hijos(); // un inicio de sesión a medias no se queda abierto
    }
}

impl eframe::App for App {
    // Ventana transparente: lo único que se ve de fondo es el marco, con su opacidad.
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        [0.0, 0.0, 0.0, 0.0]
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        // Las cuentas atrás van por minutos: basta con repintar cada 20 s.
        ctx.request_repaint_after(Duration::from_secs(20));
        // Tema: el elegido, o en «auto» el de Windows (se mira en cada fotograma: es gratis).
        let quiero_claro = match self.cfg.tema.as_str() {
            "claro" => true,
            "auto" => ctx.system_theme() == Some(egui::Theme::Light),
            _ => false,
        };
        if self.tema_aplicado != Some(quiero_claro) {
            aplicar_tema(&ctx, quiero_claro);
            self.tema_aplicado = Some(quiero_claro);
        }
        let ahora = ahora_seg();

        let alfa = (self.cfg.opacidad as u32 * 255 / 100) as u8;
        let marco = egui::Frame::new()
            .fill(Color32::from_rgba_unmultiplied(fondo().r(), fondo().g(), fondo().b(), alfa))
            .stroke(Stroke::new(1.0, Color32::from_rgba_unmultiplied(borde().r(), borde().g(), borde().b(), alfa.max(110))))
            .corner_radius(CornerRadius::same(8))
            .inner_margin(Margin::symmetric(12, 10));
        let mut alto = 0.0;
        egui::CentralPanel::no_frame().frame(marco).show(ui, |ui| {
            // Fondo: arrastrar mueve la ventana; clic derecho, el menú.
            let fondo = ui.interact(ui.max_rect(), ui.scope_id().with("fondo"), Sense::click_and_drag());
            if fondo.drag_started() {
                ctx.send_viewport_cmd(ViewportCommand::StartDrag);
            }
            fondo.context_menu(|ui| self.menu(ui, &ctx));

            let inicio = ui.cursor().top();
            let (cargando, ultimo) = {
                let e = self.estado.lock().unwrap();
                (e.cargando, e.por_sesion.values().filter_map(|r| r.ultimo_ok).max())
            };
            ui.horizontal(|ui| {
                let titulo = if self.admin { "Sesiones" } else { "Uso de cuentas" };
                ui.label(RichText::new(titulo).size(13.0).color(texto()).strong());
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if boton_cerrar(ui).on_hover_text("Cerrar el widget").clicked() {
                        ctx.send_viewport_cmd(ViewportCommand::Close);
                    }
                    if boton_actualizar(ui).on_hover_text("Actualizar ahora · clic derecho: opciones").clicked() {
                        let _ = self.tx.send(());
                    }
                    if !self.admin && enlace(ui, "Administrar").clicked() {
                        self.admin = true;
                    }
                    let txt = if cargando && !self.cfg.sesiones.is_empty() { "actualizando…".to_string() } else { hace(ultimo) };
                    ui.label(RichText::new(txt).size(11.0).color(tenue()));
                });
            });
            ui.add_space(4.0);
            let cabecera = ui.cursor().top() - inicio;
            // Se mide lo que ocupa el contenido, no el hueco que había: así la
            // ventana llega a su tamaño de una vez (con tope y barra si no cabe).
            let contenido = if self.admin { self.vista_admin(ui, &ctx) } else { self.vista_lista(ui, ahora) };
            alto = cabecera + contenido.min(ALTO_MAX_LISTA);
        });

        // La ventana mide lo que su contenido.
        let deseado = (alto + 22.0).max(60.0);
        if (deseado - self.alto_enviado).abs() > 1.0 {
            self.alto_enviado = deseado;
            ctx.send_viewport_cmd(ViewportCommand::InnerSize(Vec2::new(ANCHO, deseado)));
            ctx.request_repaint(); // repinta ya con el tamaño nuevo
        }

        // Recuerda dónde la dejaste (sin escribir el disco a cada píxel).
        let (rect, pulsado) = ctx.input(|i| (i.viewport().outer_rect, i.pointer.any_down()));
        if let Some(r) = rect {
            let cambio = self.cfg.pos.map(|p| (p - r.min).length() > 1.0).unwrap_or(true);
            if cambio && !pulsado && self.pos_guardada_en.elapsed() > Duration::from_secs(1) {
                self.cfg.pos = Some(r.min);
                self.cfg.guardar();
                self.pos_guardada_en = Instant::now();
            }
        }
    }
}

fn main() -> eframe::Result {
    let cfg = Config::cargar();
    let mut vista = egui::ViewportBuilder::default()
        .with_title("Uso de cuentas")
        .with_inner_size([ANCHO, 120.0])
        .with_decorations(false)
        .with_transparent(true)
        .with_resizable(false)
        .with_taskbar(false)
        .with_window_level(if cfg.siempre_encima { WindowLevel::AlwaysOnTop } else { WindowLevel::Normal });
    if let Some(p) = cfg.pos {
        vista = vista.with_position(p);
    }
    let opciones = eframe::NativeOptions { viewport: vista, ..Default::default() };
    eframe::run_native(
        "uso-widget",
        opciones,
        Box::new(move |cc| {
            aplicar_tema(&cc.egui_ctx, cfg.tema == "claro");
            let estado = Arc::new(Mutex::new(Estado::default()));
            let sesiones = Arc::new(Mutex::new(cfg.sesiones.clone()));
            let tx = lanzar_hilo_uso(sesiones.clone(), cfg.intervalo_seg, estado.clone(), cc.egui_ctx.clone());
            // Pruebas sin ratón: USO_WIDGET_ABRIR=admin abre el panel; =claude o =codex
            // además empieza a añadir una sesión de ese proveedor.
            let abrir_con = std::env::var("USO_WIDGET_ABRIR").unwrap_or_default();
            let login = Proveedor::desde(&abrir_con).map(|p| empezar_login(p, String::new(), cc.egui_ctx.clone()));
            Ok(Box::new(App {
                arranque: arranque_activo(),
                cfg,
                sesiones,
                estado,
                tx,
                alto_enviado: 0.0,
                pos_guardada_en: Instant::now(),
                admin: !abrir_con.is_empty(),
                nuevo_proveedor: Proveedor::Claude,
                nueva_etiqueta: String::new(),
                codigo: String::new(),
                tema_aplicado: None,
                login,
                aviso: String::new(),
                quitar_pendiente: None,
                renombrar: None,
            }))
        }),
    )
}

#[cfg(test)]
mod pruebas {
    use super::*;

    // Usa el portapapeles real: guarda lo que hubiera y lo devuelve al acabar.
    #[test]
    fn portapapeles_copia_y_pega() {
        // En la compilación de GitHub (CI=true) no hay un portapapeles de escritorio fiable.
        if std::env::var_os("CI").is_some() {
            return;
        }
        let antes = pegar();
        let ctx = egui::Context::default();
        assert!(copiar(&ctx, "ABCD-12EF9"), "copiar llega al portapapeles de Windows");
        assert_eq!(pegar().as_deref(), Some("ABCD-12EF9"));
        let codigo_claude = "DaaM4Jn0ces#qmCcZZ7cy74";
        assert!(copiar(&ctx, codigo_claude));
        assert_eq!(pegar().as_deref(), Some(codigo_claude), "el código de Claude se pega entero, con su #");
        if let Some(t) = antes { let _ = copiar(&ctx, &t); }
    }

    #[test]
    fn colores_por_umbral() {
        assert_eq!(color_uso(10.0, false), neutro());
        assert_eq!(color_uso(49.9, false), neutro());
        assert_eq!(color_uso(50.0, false), verde());
        assert_eq!(color_uso(69.9, false), verde());
        assert_eq!(color_uso(70.0, false), amarillo());
        assert_eq!(color_uso(93.9, false), amarillo());
        assert_eq!(color_uso(94.0, false), rojo());
        assert_eq!(color_uso(5.0, true), rojo(), "agotado: rojo siempre");
    }

    #[test]
    fn falta_se_lee_bien() {
        assert_eq!(falta(0), "reiniciando");
        assert_eq!(falta(30), "1 min");
        assert_eq!(falta(3 * 3600 + 5 * 60), "3h 05m");
        assert_eq!(falta(2 * 86_400 + 7 * 3600), "2d 7h");
    }

    #[test]
    fn fechas_iso() {
        assert_eq!(iso_a_epoch("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(iso_a_epoch("2026-12-12T15:30:00+00:00"), Some(1_797_089_400));
        assert_eq!(iso_a_epoch("2026-12-12T15:30:00.123456+00:00"), Some(1_797_089_400));
        assert_eq!(iso_a_epoch("2026-12-12T10:30:00-05:00"), Some(1_797_089_400));
        assert_eq!(iso_a_epoch("basura"), None);
    }

    #[test]
    fn salida_de_terminal() {
        let t = "\u{1b}[1mOpening browser\u{1b}[0m\nvisit:\n\u{1b}]8;;https://claude.ai/oauth/authorize?x=1\u{7}https://claude.ai/oauth/authorize?x=1\u{1b}]8;;\u{7}\n";
        assert_eq!(buscar_url(&quitar_ansi(t), "oauth").as_deref(), Some("https://claude.ai/oauth/authorize?x=1"));
        assert_eq!(buscar_url("ve a (https://auth.openai.com/codex/device).", "").as_deref(), Some("https://auth.openai.com/codex/device"));
        assert!(es_codigo_dispositivo("   ABCD-12EF9 "));
        assert!(!es_codigo_dispositivo("abcd-1234"));
        assert!(!es_codigo_dispositivo("2026-12-12"));
    }

    #[test]
    fn limites_de_cada_proveedor() {
        let c = limites_claude(&json!({"five_hour": {"utilization": 42.0, "resets_at": "2026-12-12T15:30:00+00:00"}, "seven_day": {"utilization": 100.0, "resets_at": null}, "seven_day_opus": null}));
        assert_eq!(c.len(), 2);
        assert_eq!((c[0].corto.as_str(), c[0].pct, c[0].reinicia, c[0].agotado), ("5 h", Some(42.0), Some(1_797_089_400), false));
        assert!(c[1].agotado);
        let x = limites_codex(&json!({"primary": {"usedPercent": 9, "windowDurationMins": 300, "resetsAt": 1_797_089_400}, "secondary": {"usedPercent": 22, "windowDurationMins": 10080}}));
        assert_eq!((x[0].corto.as_str(), x[0].pct, x[0].reinicia), ("5 h", Some(9.0), Some(1_797_089_400)));
        assert_eq!(x[1].corto, "7 d");
    }
}
