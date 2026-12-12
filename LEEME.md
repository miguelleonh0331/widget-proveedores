# Uso de cuentas (widget)

Baúl local de sesiones de **Claude** y **ChatGPT (Codex)** en una ventana
pequeña, semitransparente y siempre visible: uso de las ventanas de 5 horas y
7 días, % usado y cuánto falta para el reinicio. No depende de ningún servidor.

## Usarlo

- Abre «Uso de cuentas» en el escritorio (`app\uso-widget.exe`).
- **Arrastrar** desde cualquier parte: mueve la ventana (recuerda dónde la dejas).
- **Flecha circular**: actualiza ya. **Administrar**: sesiones y opciones.
- **Clic derecho**: Actualizar ahora · Administrar · Vista compacta · Siempre encima · Salir.
- Se actualiza sola cada 2 minutos; las cuentas atrás avanzan sin preguntar a nadie.
- Colores: verde < 70 %, naranja 70–89 %, rojo ≥ 90 % o límite agotado.

## Añadir una sesión (Administrar → AÑADIR SESIÓN)

1. Elige **Claude** o **ChatGPT (Codex)** y, si quieres, un nombre.
2. **Generar enlace**.
   - **Claude**: abre el enlace (o cópialo al navegador o perfil de esa
     cuenta), inicia sesión, copia el código que te da la página y pégalo en
     el widget → **Conectar**.
   - **ChatGPT**: abre el enlace, inicia sesión y escribe en la página el
     código que muestra el widget. La sesión se añade sola al terminar.
     Si la página no acepta códigos de dispositivo, actívalo en ChatGPT →
     Ajustes → Seguridad.
3. Sale «✓ Añadida» y la sesión aparece en la lista.

En SESIONES: casilla para mostrarla u ocultarla, **Nombre** para renombrarla y
**Quitar** (dos clics separados) para borrarla de este PC.

## Dónde queda cada cosa

- `app\sesiones\<id>\`: una carpeta por sesión. La escribe el propio programa
  oficial (`claude auth login` con CLAUDE_CONFIG_DIR, `codex login
  --device-auth` con CODEX_HOME). Ahí van las credenciales: no la compartas.
- `app\codex\`: Codex CLI 0.174.0 oficial (descargado de github.com/openai/codex,
  huella SHA-256 comprobada con la de winget).
- Claude Code se usa el que ya está instalado (winget).
- `app\uso-widget.json`: sesiones (sin credenciales), opciones y posición.

## Qué consulta

- Claude: `GET https://api.anthropic.com/api/oauth/usage` con el token de la sesión.
  Si el token caducó, primero `claude auth status` en su carpeta para renovarlo.
- ChatGPT: `codex app-server` → `account/read` y `account/rateLimits/read`.

Cada sesión solo habla con su proveedor.

## Opciones

Vista compacta, siempre encima, arrancar con Windows y **Fondo** (opacidad
20–100 %, por defecto 50 %; el texto siempre se ve entero).

## Compilar

```powershell
cargo build --release
cargo test --release
```

Rust + eframe/egui (OpenGL), ureq y serde_json. Un solo `.exe`. Para probar sin
ratón: `USO_WIDGET_ABRIR=admin` abre el panel; `=claude` o `=codex` además
empieza a añadir una sesión de ese proveedor.
