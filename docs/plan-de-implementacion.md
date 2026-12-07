# Inkora: plan de implementación

> Estado: borrador 2 · Plataforma inicial: Windows 11 · Lenguaje: Rust

## 1. Qué construimos

Inkora es una aplicación de escritorio que convierte una grabación de pantalla en material de estudio.

1. **Entrada**: grabar pantalla o ventana con su audio desde Inkora, o importar un video existente.
2. **Notas sincronizadas**: mientras se graba o reproduce, el usuario escribe notas en un panel tipo chat. Cada nota queda anclada a un instante del video.
3. **Procesamiento**: transcripción local con Whisper. Detección de los momentos donde el locutor *muestra* algo que no *dice*. Análisis visual de esos fotogramas.
4. **Salidas**: resumen, guía paso a paso con capturas, demo guiada navegable y un chat para preguntar sobre la sesión. Todo enlaza al instante exacto del video.
5. **IA intercambiable**: modelos locales (Ollama, LM Studio, llama.cpp), API keys (OpenAI, Anthropic, Gemini, OpenRouter) y agentes con suscripción (Claude Code, Codex, OpenCode Go, Antigravity) usando sus CLIs oficiales, como T3 Code.
6. **Instrucciones de sesión (prompt inicial)**: texto libre y opcional que el usuario escribe al grabar, al importar o después, y que guía a la IA en dos sentidos:
   - *qué hay en el video o el audio* (por ejemplo, "se muestra un documento Word", "el que habla en inglés es el invitado");
   - *qué salida espera* (formato, nivel de detalle y fidelidad: literal o resumida).

   Ejemplo: *"A lo largo del video se está mostrando un documento Word con varios puntos y texto que me interesan de forma literal, sin modificación ni resúmenes. Utilizando el video, trata de recrear ese documento con la información disponible."*

   Las instrucciones se pueden editar y regenerar, guardar como plantilla y reutilizar. Si piden una salida que no es resumen, guía ni demo, se genera como **salida personalizada** junto a las demás.

**Principio rector:** el tiempo del archivo (`t_ms`, milisegundos de media) es la clave común. Notas, segmentos de transcripción, fotogramas, pasos de la guía y citas del chat se referencian por `t_ms`. Así todo sigue enlazado al reabrir la sesión o al regenerar resultados con otro modelo.

## 2. Stack tecnológico

| Área | Elección | Notas |
|---|---|---|
| UI | **GPUI** vía **`gpui-kit` 0.12** (crates.io) | `gpui-kit` fija un snapshot de GPUI publicado como `gpui-pre` (0.3.15 = `zed@a36d485`) e incluye `gpui-component`, así ambos siempre coinciden. Destino: el repo oficial [`zed-industries/gpui`](https://github.com/zed-industries/gpui), anunciado en nov. 2026 pero aún sin código ni releases (dic. 2026). Migrar cuando publique su primer release. |
| Captura | **libobs** vía `libobs-rs` | `libobs-simple` + `libobs-wrapper` con OBS 32.1.0 ([ADR 0002](adr/0002-captura-con-libobs.md)). |
| Media (importar, extraer) | **FFmpeg** | Binario empaquetado e invocado como subproceso para probe, extracción de audio, fotogramas, detección de escena y clips. Más adelante, `ffmpeg-next` si hace falta en proceso. |
| Reproductor | **libmpv** en ventana hija nativa | Cargado en tiempo de ejecución; render por software solo si hay que dibujar encima del video ([ADR 0001](adr/0001-reproductor-de-video.md)). |
| Transcripción | **whisper.cpp** vía `whisper-rs` | Features `cuda` / `vulkan`. VAD activado. Timestamps por palabra. Modelos descargados en el primer uso con checksum. |
| OCR | **Windows.Media.Ocr** (crate `windows`) | Local, gratis, suficiente para texto de UI y terminal. |
| Similitud de imagen | `image` + `image_hasher` | Hash perceptual para descartar fotogramas repetidos. |
| Persistencia | **SQLite** (`rusqlite` + migraciones) + FTS5 | Una base global y una carpeta por sesión. |
| Async / jobs | `tokio` | Pipeline en segundo plano con progreso hacia la UI. |
| IA (HTTP) | `reqwest` + `serde` + `schemars` | Salidas estructuradas con JSON Schema, validación y reintento. |
| IA (agentes) | CLIs oficiales: `claude`, `codex`, `opencode` (servidor HTTP) y `agy` (ACP vía `agent-client-protocol`) | Desde la fase 3. La suscripción del usuario se usa igual que en T3 Code: un adaptador por proveedor sobre el CLI ya autenticado. |
| Secretos | `keyring` | API keys en el Administrador de credenciales de Windows, nunca en SQLite. |
| Logs | `tracing` + archivo rotativo | |
| Empaquetado | `cargo-packager` o WiX (MSI) | Incluye DLLs y plugins de OBS, FFmpeg y runtime. |

## 3. Arquitectura

```
┌──────────────────────────── inkora-app (GPUI) ────────────────────────────┐
│ Inicio · Grabación (preview + notas) · Sesión (player, timeline, notas,   │
│ transcripción, resumen, guía, demo, chat) · Ajustes (proveedores, modelos)│
└───────┬──────────────┬──────────────────┬───────────────────┬─────────────┘
        │              │                  │                   │
  inkora-capture  inkora-media      inkora-pipeline      inkora-ai
  (libobs)        (ffmpeg, player)  (jobs, caché)        (proveedores)
        │              │             │    │    │              │
        │              │   inkora-transcribe  inkora-vision   │
        │              │   (whisper)          (frames, OCR)   │
        └──────────────┴──────────┬───────────────────────────┘
                          inkora-store (SQLite + archivos)
                          inkora-core  (tipos de dominio)
```

### Workspace de Cargo

```
inkora/
├─ Cargo.toml                 # workspace, versiones compartidas
├─ rust-toolchain.toml        # Rust estable fijado, target x86_64-pc-windows-msvc
├─ crates/
│  ├─ inkora-app/             # binario GPUI: vistas, estado de UI, atajos
│  ├─ inkora-core/            # Session, Note, Segment, Frame, Moment, Step, t_ms
│  ├─ inkora-store/           # SQLite, migraciones, layout de carpetas
│  ├─ inkora-media/           # ffprobe, extracción, fotogramas, escenas, player
│  ├─ inkora-capture/         # wrapper seguro de libobs (feature "capture")
│  ├─ inkora-transcribe/      # whisper-rs, gestión de modelos
│  ├─ inkora-vision/          # selección de fotogramas, phash, OCR, recortes
│  ├─ inkora-ai/              # trait Provider + adaptadores
│  ├─ inkora-pipeline/        # grafo de etapas, reanudación, caché
│  └─ inkora-export/          # Markdown, HTML autocontenido, DOCX (PDF más tarde)
├─ crates/inkora-pipeline/prompts/  # plantillas versionadas (plan, mapa, visión, resumen, guía…)
├─ xtask/                     # descarga de deps (OBS, FFmpeg, modelos), empaquetado
├─ tests/fixtures/            # videos cortos generados con ffmpeg
└─ docs/
```

La regla de dependencias: `inkora-core` no depende de nada del proyecto. La UI habla con `pipeline`, `store`, `capture`, `media` y `export`, y con `ai` solo para los ajustes (detección, inicio de sesión, claves y prueba de conexión). Los proveedores de IA no conocen la UI.

### Carpeta de una sesión

```
%APPDATA%\Inkora\sessions\<uuid>\
├─ media.mkv / media.mp4      # original importado (o referencia) o grabación
├─ audio.wav                  # 16 kHz mono para Whisper (por pista si hay varias)
├─ frames\<t_ms>.jpg          # capturas de los momentos; <t_ms>-marcado.jpg con el elemento resaltado
└─ work\                      # índice visual, estado de reanudación y carpetas de trabajo de la IA
```

Al importar, el usuario elige entre **copiar** el archivo o **referenciarlo** (por defecto referenciar si pesa más de cierto umbral, guardando hash y tamaño para detectar cambios).

## 4. Modelo de datos (SQLite)

| Tabla | Campos clave |
|---|---|
| `sessions` | id, title, source (`recorded`/`imported`), media_path, duration_ms, created_at, status, active_brief_id |
| `session_briefs` | id, session_id, version, text (instrucciones del usuario), plan_json (interpretación estructurada), created_at |
| `brief_templates` | id, name, text, created_at |
| `media_tracks` | session_id, index, kind (video/audio), label (`mic`, `app`, `mix`), codec |
| `notes` | id, session_id, t_ms, text, kind (`note`, `marker`, `question`), origin (`live`, `review`) |
| `transcript_segments` | session_id, start_ms, end_ms, text, speaker?, track, confidence |
| `transcript_words` | segment_id, start_ms, end_ms, word, prob |
| `frames` | id, session_id, t_ms, path, phash, scene_score, sharpness, reason (`scene`, `note`, `cue`, `moment`, `brief`), ocr_text |
| `moments` | id, session_id, start_ms, end_ms, cue_text, question, source (`transcript`, `note`, `visual`) |
| `steps` | id, session_id, moment_id, order, title, action, commands_json, ui_targets_json, frame_ids |
| `artifacts` | session_id, kind (`summary`, `guide`, `demo`, `chapters`, `custom`), title, brief_id, content_json, provider, model, prompt_version, input_hash, created_at |
| `chat_messages` | session_id, role, content, citations_json (lista de `t_ms`), provider |
| `jobs` | session_id, stage, status, progress, error, input_hash, started_at, finished_at |
| `providers` | id, kind, name, base_url, model, capabilities_json (la key va a `keyring`) |

FTS5 sobre transcripción, notas y OCR para búsqueda dentro de la sesión y entre sesiones.

## 5. Pipeline de procesamiento

Cada etapa guarda su resultado con un `input_hash` (entradas + modelo + versión de prompt + instrucciones de sesión si la etapa las usa). Si nada cambió, no se repite. Si la app se cierra, se reanuda en la etapa pendiente.

0. **Interpretar instrucciones** (solo si el usuario escribió alguna): el LLM convierte el texto libre en un plan estructurado (`plan_json`, validado con schema):
   - *objetivos*: qué buscar y dónde (`visual`, `audio` o ambos), por ejemplo "documento Word en pantalla";
   - *salida*: tipo (`summary`, `guide`, `demo` o `custom`), título y formato (Markdown, tabla, lista…);
   - *fidelidad*: `literal` (transcribir sin parafrasear) o `synthesized` (resumir y reordenar);
   - *muestreo*: denso mientras el objetivo visual está en pantalla o normal por momentos;
   - *vocabulario*: nombres propios y términos que entran al *initial prompt* de Whisper (ver [ADR 0003](adr/0003-transcripcion-local.md)).

   La UI muestra el plan para que el usuario lo confirme o corrija antes de las etapas caras. Sin instrucciones, el pipeline usa el plan por defecto (resumen + guía).
1. **Probe**: duración, pistas, fps, resolución (`ffprobe`).
2. **Extraer audio**: WAV 16 kHz mono. Si hay pista de micrófono separada (grabaciones de Inkora), transcribir esa: es la voz del locutor sin ruido de la app.
3. **Transcribir**: whisper.cpp con VAD, idioma autodetectado o fijado por el usuario, timestamps por palabra. Progreso en vivo hacia la UI. Corre en segundo plano desde el archivo, sin reproducirlo, por bloques de ~5 minutos que se guardan al terminar cada uno.
4. **Capítulos**: el LLM divide la transcripción en secciones con título y rango de tiempo. Para videos largos, por ventanas con solapamiento (map-reduce).
5. **Detectar momentos**. Tres fuentes combinadas:
   - *Transcripción*: el LLM marca frases donde se muestra sin explicar ("aquí podemos ver…", "hacemos esto", "como ven en pantalla") y devuelve rango y qué hay que averiguar visualmente.
   - *Notas del usuario*: cada nota es un momento de prioridad alta y su texto entra al prompt como pista.
   - *Cambios visuales*: puntuación de escena de FFmpeg, para cambios de ventana o UI que nadie narra.
6. **Seleccionar fotogramas**: por momento, antes / durante / después, más los cambios de escena dentro del rango. Descartar duplicados con hash perceptual. Límite configurable por momento.
7. **OCR**: texto de cada fotograma seleccionado (comandos, rutas, botones). Barato y local; reduce lo que el modelo visual tiene que adivinar.
8. **Análisis visual**: por momento, enviar fotogramas + transcripción del rango + OCR + notas a un modelo con visión. Salida estructurada: acción realizada, comandos escritos, elementos de UI con caja aproximada, resultado observado, confianza.
9. **Síntesis**:
   - **Resumen**: puntos clave, conceptos, herramientas mencionadas, pendientes. Cada punto con su `t_ms`.
   - **Guía paso a paso**: pasos numerados con captura recortada y resaltado, comandos copiables y enlace al instante.
   - **Demo guiada**: secuencia de fotogramas con *hotspots* sobre el elemento a pulsar y texto por paso. Navegable dentro de Inkora y exportable a HTML autocontenido.
   - **Salida personalizada**: la que pidan las instrucciones de sesión, con el formato y la fidelidad del plan. Cada bloque enlaza a los `t_ms` de donde salió.
   - Opcional: clips cortos o GIF de un paso con FFmpeg.
10. **Índice para el chat**: transcripción, notas, OCR y descripciones de fotogramas listos para responder con citas. Las instrucciones de sesión también entran como contexto del chat.

Si el proveedor no tiene visión, las etapas 8 y 9 trabajan con transcripción + OCR y la UI lo indica. Si el video no tiene audio, el pipeline sigue con momentos visuales y notas.

### Modo literal: reconstruir lo que se muestra

Caso del ejemplo: un documento que se ve en pantalla (Word, PDF, una página web, código) y que el usuario quiere tal cual, sin resumir. Las etapas 5 a 9 cambian así cuando el plan pide `fidelity: literal` sobre un objetivo visual:

1. **Localizar el objetivo**: muestreo cada 0,5–1 s, OCR rápido y clasificación (el VLM o reglas sobre el OCR) para marcar los intervalos donde el documento está visible.
2. **Mejor fotograma por posición**: dentro de cada intervalo, agrupar fotogramas por contenido (hash perceptual + texto OCR) y quedarse con el más nítido de cada grupo (varianza del laplaciano, sin desenfoque de movimiento ni transiciones). Si el video tiene zoom o la ventana es pequeña, recortar la región del documento a resolución completa.
3. **Transcripción por fotograma**: OCR a resolución completa primero (fuente de verdad del texto) y luego el VLM con el fotograma + el OCR para recuperar la estructura (títulos, viñetas, numeración, tablas, negritas) y corregir errores evidentes del OCR, con instrucción de **no reescribir**.
4. **Unir posiciones de desplazamiento**: alinear el texto de fotogramas consecutivos por las líneas que se solapan (comparación de secuencias) para formar un solo documento sin duplicados, siguiendo el orden en que aparece en pantalla.
5. **Huecos y verificación**: lo que nunca se vio completo o no se lee se marca como `[ilegible · mm:ss]` o `[no mostrado]`, nunca se inventa. Cada párrafo guarda los `t_ms` de los fotogramas de donde salió. Una comprobación final compara el resultado con el OCR y señala las líneas que no aparecen en ningún fotograma.
6. **Exportar**: Markdown y DOCX conservando la estructura, con un anexo opcional de fotogramas fuente.

El audio sigue disponible como contexto (por ejemplo, si el locutor lee en voz alta una parte que se ve borrosa), pero en modo literal solo sirve para marcar coincidencias, no para rellenar texto.

## 6. Capa de IA

```rust
pub trait Provider: Send + Sync {
    fn capabilities(&self) -> Capabilities; // vision, json_schema, streaming, max_context, local
    async fn complete(&self, req: CompletionRequest) -> Result<Completion>;
    async fn stream(&self, req: CompletionRequest) -> Result<CompletionStream>;
}
```

| Adaptador | Cubre | Orden |
|---|---|---|
| **OpenAI-compatible** | OpenAI, OpenRouter, Ollama, LM Studio, llama.cpp server, vLLM | Primero: un solo adaptador da local y nube. |
| **Anthropic** | API de Claude | Segundo. |
| **Gemini** | API de Gemini | Tercero. |
| **Claude Code** | Suscripción Claude Pro/Max, por `claude -p` | Fase 3 (ver abajo). |
| **Codex** | Suscripción ChatGPT, por `codex exec` | Fase 3 (ver abajo). |
| **OpenCode** | OpenCode Go y otros proveedores de OpenCode, por su servidor HTTP local | Fase 3 (ver abajo). |
| **Antigravity** | Cuenta de Google, por `agy acp` (ACP) | Fase 3 (ver abajo). |

Decisiones de esta capa:

- **Prompts versionados** en `prompts/` con un `prompt_version` que entra al `input_hash`.
- **Salidas estructuradas**: JSON Schema generado con `schemars`. Si el modelo no soporta schema nativo, se pide JSON en el prompt, se valida y se reintenta una vez con el error.
- **Presupuesto de contexto**: si la sesión cabe, se envía completa. Si no, map-reduce por capítulos. Para el chat, recuperación por FTS5 primero y embeddings locales solo si hace falta.
- **Instrucciones de sesión**: entran en todos los prompts de análisis y síntesis como un bloque delimitado de *instrucciones del usuario*, separado de las instrucciones del sistema, que siguen mandando sobre el formato JSON, las citas por `t_ms` y la regla de no inventar. Cambiarlas invalida solo las etapas que las usan (por su `input_hash`), no la transcripción ni el OCR ya hechos, salvo que cambie el vocabulario para Whisper.
- **Asignación por tarea**: el usuario puede elegir un proveedor para transcripción + texto y otro para visión (por ejemplo, Qwen local para el resumen y un modelo en la nube solo para los fotogramas).
- **Privacidad**: antes de enviar fotogramas a un proveedor en la nube, confirmación por sesión. Registro visible de qué se envió y a quién. Modo "solo local" que bloquea proveedores remotos.

### Agentes con suscripción: igual que T3 Code

Objetivo: quien ya paga una suscripción puede generar resumen, guía y salidas personalizadas sin API key ni coste por token. Se copia la forma en que lo hace [T3 Code](https://github.com/pingdotgg/t3code): Inkora no implementa un login propio, sino que lanza el CLI oficial de cada agente, que usa su propio inicio de sesión. Las credenciales se quedan en el almacén del agente, y Inkora nunca las lee ni las guarda.

Proveedores de la primera versión:

| Proveedor | Suscripción | CLI (versión probada) |
|---|---|---|
| **Claude Code** | Claude Pro/Max | `claude` 2.1.337 |
| **Codex** | ChatGPT Plus/Pro | `codex` 0.174.0 |
| **OpenCode** | OpenCode Go (y los demás proveedores que OpenCode tenga configurados) | `opencode` 2.4.5 (mínimo 2.0.18) |
| **Antigravity** | Cuenta de Google; incluye los modelos Claude y GPT si el plan los trae | `agy` 1.5.23 (mínimo 1.5.1; 1.5.22 para ver cupos) |

T3 Code tiene dos caminos por proveedor:
- **Hilos interactivos**: para Claude, el Claude Agent SDK; para Codex, `codex app-server`; para OpenCode, su servidor HTTP; para Antigravity, ACP.
- **Generación de texto**: para tareas de fondo como títulos, mensajes de commit o limpieza de dictado. Lanza una ejecución corta por petición, con las herramientas apagadas, salida estructurada y sin dejar rastro en el historial del agente.

Las etapas de análisis de Inkora son exactamente este segundo caso, así que en la fase 3 se implementa ese camino, uno por proveedor:

**Claude Code** (como `ClaudeTextGeneration` de T3 Code)
- Comando: `claude -p --output-format json --json-schema <schema> --model <m> [--effort <e>] --tools "" --disable-slash-commands --no-session-persistence --strict-mcp-config --permission-mode dontAsk`, con el prompt por stdin.
- Con imágenes se usa `--input-format stream-json --output-format stream-json --verbose`, porque `claude -p` solo acepta imágenes como bloques de contenido de un mensaje stream-json. Si el modelo rechaza imágenes, se repite sin ellas y se recuerda que ese modelo es solo texto.
- El resultado se lee de `structured_output`.
- No se usa `--bare`, porque ese modo ignora el inicio de sesión y exige `ANTHROPIC_API_KEY`.
- Se respeta `CLAUDE_CONFIG_DIR` para usar otra cuenta.

**Codex** (como `CodexTextGeneration`)
- Comando: `codex exec --ephemeral --skip-git-repo-check -s read-only --model <m> -c model_reasoning_effort="<e>" --output-schema <schema.json> --output-last-message <salida.json> --image <ruta>… -`, con el prompt por stdin.
- Se apagan conectores, plugins, apps y hooks (`-c features.connectors=false`, `features.plugins=false`, `features.apps=false`, `features.hooks=false`).
- También se apaga cada servidor MCP del usuario, que se obtienen con `codex mcp list --json`: un MCP podría actuar sobre el prompt.
- Se respeta `CODEX_HOME` para usar otra cuenta.

**OpenCode** (como `provider-opencode/textGeneration`)
- Inkora arranca un servidor local administrado (`opencode serve` con contraseña generada) o usa uno externo si se configura su URL y contraseña. Habla con él por su API HTTP.
- Cada petición:
  - crea una sesión con permisos `*` → `deny` y `read` → `allow`; T3 Code deja `read` porque OpenCode Zen rechaza peticiones de modelos gratuitos sin herramientas;
  - envía el texto y las imágenes como partes de archivo;
  - borra la sesión al terminar y la aborta si se cancela.
- El modelo se elige como `proveedor/modelo` (por ejemplo, un modelo de OpenCode Go).
- Salida estructurada: no hay schema nativo, así que se pide JSON en el prompt, se valida y se reintenta una vez con el error.

**Antigravity** (como `AntigravityTextGeneration`)
- Comando: `agy acp`. Antigravity es el agente ACP oficial de Google, así que aquí se habla ACP por stdio con el crate `agent-client-protocol`.
- Cada petición:
  - abre una sesión en modo `default`;
  - elige el modelo y el nivel de razonamiento entre las opciones que anuncia la sesión;
  - envía el prompt precedido de «Usa solo la entrada de abajo. No uses herramientas, no leas ni escribas archivos, no ejecutes comandos ni hagas preguntas. Devuelve solo el JSON pedido.».
- Al terminar se comprueba que el directorio de trabajo no tenga archivos nuevos. Si los tiene, la etapa falla.
- Imágenes: van como bloques de imagen.
- Salida estructurada: no hay schema nativo, así que se usa el mismo respaldo que en OpenCode.

Reglas comunes:
- **Directorio de trabajo**: cada ejecución corre en `work/ai/<etapa>/` dentro de la carpeta de la sesión. Solo contiene lo que esa etapa envía, y el resultado es siempre la respuesta del agente, nunca archivos que escriba.
- **Iniciar sesión**:
  - Ajustes detecta cada CLI en el `PATH` (o en una ruta elegida), muestra su versión y si hay sesión iniciada, y ofrece *Probar conexión*.
  - *Iniciar sesión* abre una terminal con el comando propio del agente (`claude auth login`, `codex login`, `opencode auth login`, el inicio de sesión de `agy`), que usa el navegador.
  - Si un CLI falta, se enlaza su instalador oficial. A diferencia de T3 Code, Inkora no lo instala él mismo en la fase 3.
- **Modelo y esfuerzo**: cada proveedor tiene los suyos por defecto. En la página *Qué modelo hace qué* de Ajustes, cada tarea del análisis (entender las instrucciones, capítulos y momentos, capturas, resumen, guía y salidas personalizadas) puede usar otro proveedor, o el mismo con otro modelo y esfuerzo. Las tareas sin elección propia usan el proveedor predeterminado.
- **Cupos**:
  - Si la suscripción se queda sin cupo, la etapa queda en pausa (no fallida) con la ventana agotada y la hora de reinicio, y se retoma sola a esa hora o a mano.
  - Ajustes muestra los cupos restantes cuando el CLI los informa (`agy usage`; los límites de Claude y Codex; los de OpenCode Go).
- **Tiempo máximo y concurrencia**: cada ejecución tiene tiempo máximo y se puede cancelar. Hay un solo turno a la vez por proveedor, dentro de la misma cola en segundo plano que la transcripción.
- **Privacidad**: estos proveedores cuentan como nube a efectos de confirmación, registro de envíos y modo solo local.
- **Versiones**:
  - Las opciones de estos CLIs cambian a menudo. Inkora guarda la versión probada de cada uno, avisa si la instalada es más antigua que la mínima o más nueva que la probada, y tiene pruebas con salidas grabadas de cada CLI.
  - Antes de tocar un adaptador, revisar cómo lo hace T3 Code en ese momento (`apps/server/src/textGeneration/`, `packages/provider-opencode/src/server/textGeneration.ts`).
- **Más adelante**:
  - el chat de la fase 5 usará el camino interactivo de cada proveedor (sesión o hilo persistente);
  - otros agentes del registro ACP se podrán añadir con un comando local, como en T3 Code.

## 7. Grabación con libobs

- **Fuentes (Windows)**: `monitor_capture`, `window_capture`, `wasapi_output_capture` (audio del sistema), `wasapi_input_capture` (micrófono) y `wasapi_process_output_capture` (audio de una aplicación concreta).
- **Pistas de audio separadas**: pista 1 mezcla, pista 2 micrófono, pista 3 aplicación. Esto mejora mucho la transcripción.
- **Codificador**: hardware si está disponible (NVENC, AMF, QSV) y x264 como respaldo. Contenedor MKV durante la grabación (resiste cortes) y remux a MP4 al terminar.
- **Preview**: display de libobs sobre una ventana hija nativa dentro de la ventana de GPUI.
- **Reloj de notas**: `t_ms` = tiempo desde el inicio de la salida menos las pausas acumuladas, tomado de las señales de inicio, pausa y reanudación de la salida de OBS. Prueba obligatoria: notas sincronizadas tras pausar y reanudar.
- **Al detener**: se crea la sesión con las notas ya guardadas y se lanza el pipeline.
- **Distribución**: `xtask` descarga una versión fija de OBS y copia `obs.dll`, sus dependencias, `obs-plugins/64bit` (solo los módulos usados) y `data/`. Prueba en un Windows limpio sin OBS instalado.

## 8. Interfaz (GPUI)

- **Inicio**: sesiones recientes, botones *Grabar* e *Importar video*, arrastrar y soltar.
- **Grabación e importación**: campo opcional *Instrucciones para la IA* (área de texto que crece, con selector de plantillas) en el diálogo de grabar y en el de importar.
- **Grabación**: selector de fuente y audio, preview, temporizador, panel de notas con `Enter` para enviar y atajo global para marcador rápido.
- **Sesión**:
  - Reproductor con timeline. La timeline muestra notas, capítulos y momentos como marcas, y los intervalos donde se detectó el objetivo de las instrucciones.
  - Panel lateral con pestañas: *Notas*, *Transcripción* (resalta el segmento actual, clic para saltar), *Resumen*, *Guía*, *Demo*, *Chat* y una pestaña por cada salida personalizada.
  - Bloque *Instrucciones* en la cabecera de la sesión: ver y editar el texto, revisar el plan interpretado, *Regenerar* y *Guardar como plantilla*. Las versiones anteriores quedan en el historial.
  - En la salida personalizada, cada párrafo enlaza al fotograma fuente y los huecos `[ilegible]` llevan al instante para revisarlos a mano.
  - Cualquier `t_ms` mostrado es clicable y lleva el reproductor a ese instante.
  - Barra de progreso del pipeline por etapa, con reintento por etapa.
- **Ajustes**: proveedores y modelos, prueba de conexión, modelos de Whisper descargados, GPU, carpeta de sesiones, modo solo local.

## 9. Fases de implementación

Cada fase termina con algo usable y un criterio de salida comprobable.

### Fase 0 — Fundaciones y spikes

Objetivo: eliminar los riesgos técnicos antes de construir encima.

- Workspace de Cargo, `rust-toolchain.toml`, CI en GitHub Actions (`windows-latest`: fmt, clippy, tests).
- Ventana GPUI mínima con el layout principal.
- **S1 Reproductor en GPUI**: comparar libmpv (render por software) contra FFmpeg + `cpal`. Medir: reproducción fluida de 1080p30 con audio, seek preciso, CPU, escribir en un input mientras el video corre.
- **S2 libobs desde Rust**: grabar una ventana con audio de sistema y micrófono en pistas separadas a MKV.
- **S3 whisper-rs**: transcribir 10 minutos en español con GPU y medir tiempo en el equipo objetivo.

**Salida:** decisiones registradas en `docs/adr/` (reproductor, bindings de OBS, modelo Whisper por defecto) con las mediciones.

**Estado (2026-12-06):** completada, incluidas las pruebas manuales.
[ADR 0001](adr/0001-reproductor-de-video.md): libmpv en ventana hija.
[ADR 0002](adr/0002-captura-con-libobs.md): `libobs-rs` con OBS 32.1.0.
[ADR 0003](adr/0003-transcripcion-local.md): `large-v3-turbo-q5_0` con CUDA.
Pruebas manuales: notas fluidas durante la reproducción (S1) y micrófono a −12,7 dB en su pista (S2).

### Fase 1 — Importar y revisar

- `inkora-core`, `inkora-store` con migraciones.
- Importar video (diálogo y arrastrar), probe, crear sesión.
- Reproductor, timeline, notas con `t_ms`, clic en nota para saltar.
- Lista de sesiones y reapertura.
- Campo *Instrucciones para la IA* al importar y en la sesión, guardado en `session_briefs` (todavía sin uso hasta la fase 3).

**Salida:** importo un video, escribo tres notas mientras se reproduce, cierro la app, la reabro y cada nota me lleva a su instante.

**Estado (2026-12-06):** completada. Criterio de salida comprobado en la app (importar, tres notas durante la reproducción, cerrar, reabrir y saltar a cada nota).
- Crates nuevos: `inkora-store` (SQLite con migraciones por `user_version`; tablas `sessions`, `media_tracks`, `notes`, `session_briefs`, `brief_templates`) e `inkora-media` (ffprobe, huella del archivo, reproductor libmpv en ventana hija).
- La nota se ancla al instante en que se **empieza a escribir**, no al pulsar Enter.
- Clic en la línea de tiempo para saltar, con imán a las marcas de notas.
- Archivo movido o borrado: la sesión lo indica y permite buscarlo; si el tamaño o la huella no coinciden, avisa.
- `inkora <video>` abre el formulario de importación.
- Sin ffprobe se puede importar igual y la duración la da el reproductor.

### Fase 2 — Transcripción local

- Extracción de audio, gestión y descarga de modelos Whisper, transcripción en segundo plano con progreso.
- Panel de transcripción sincronizado y búsqueda FTS5.
- Sistema de jobs reanudable con `input_hash`.
- **Transcribir sin mirar ni escuchar.** La transcripción no depende del reproductor: lee el audio directamente del archivo, así que sigue con la ventana minimizada o tapada, con otra sesión abierta o con el video en pausa, y no suena nada. El usuario puede dejarla corriendo mientras hace otras cosas en el equipo:
  - el trabajo corre con prioridad baja (y, en CPU, con la mitad de los núcleos) para no entorpecer al resto del equipo;
  - el progreso se ve en el botón de la barra de tareas y en la lista de sesiones, y el botón parpadea al terminar si la ventana no está al frente;
  - se puede pedir al importar ("Transcribir al importar") y queda en cola si ya hay otra en curso;
  - al cerrar con una transcripción en curso, Inkora ofrece minimizar; si se cierra igual, retoma en el siguiente arranque desde el último bloque guardado.

**Salida:** un video de 30 minutos se transcribe sin congelar la UI, también con la app minimizada y sin reproducir el video; la transcripción sigue al reproductor y al cerrar a mitad la app retoma donde quedó.

**Estado (2026-12-06):** completada. Criterio de salida comprobado en la app con un video de 30 minutos (build CUDA, RTX 4060 Ti, ~10 s por bloque de 5 minutos): se transcribió al importar con el video en pausa; siguió con la ventana minimizada; al cerrar en el bloque 5 de 6 retomó en el 6 al volver a abrir, sin repetir líneas; el panel siguió al reproductor tras saltar al minuto 12; y la búsqueda de «politica» encontró «política».
- Crates nuevos:
  - `inkora-transcribe`: catálogo de modelos con descarga reanudable y verificación SHA-256, bloques de ~5 minutos cortados en silencios, y motor whisper.cpp con VAD Silero y tiempos por palabra;
  - `inkora-pipeline`: cola con un hilo de prioridad baja y su propia conexión a SQLite.
- `inkora-media` extrae el audio con ffmpeg (sin ventana de consola y con prioridad baja) y prefiere la pista `mic`.
- SQLite v2:
  - tablas `jobs`, `transcript_segments` y `transcript_words`;
  - FTS5 (`transcript_fts`, `notes_fts`) que ignora tildes y mayúsculas;
  - la última palabra de la búsqueda cuenta como prefijo.
- Reanudación: el `input_hash` cubre versión del pipeline, huella del archivo, pista, modelo e idioma.
  - Cada bloque se guarda al terminar.
  - Si algo cambia, se empieza de cero.
  - «Rehacer» fuerza el reinicio.
- Modelo por defecto: large-v3-turbo q5 con GPU y small en CPU (`INKORA_WHISPER_MODEL` para otro). Se descarga la primera vez a `models/`.
- Idioma: español, inglés o detección automática, al importar o desde el panel.
- whisper-rs 0.16: `set_abort_callback_safe` registra mal el callback y hace fallar el encoder. Se usa la API cruda con un puntero al indicador de cancelación.
- Pendiente para más adelante:
  - elegir modelo desde la UI;
  - mostrar las palabras con baja confianza;
  - exportar la transcripción (SRT/VTT).

### Fase 3 — Entender lo mostrado

- `inkora-ai` con adaptador OpenAI-compatible (Ollama o LM Studio y un proveedor en la nube) y luego Anthropic.
- **Agentes con suscripción, igual que T3 Code**: Claude Code, Codex, OpenCode (OpenCode Go) y Antigravity, sin API key ni pago por tokens (detalle en la sección 6). Ajustes muestra los CLIs instalados, su versión y sesión, modelo y esfuerzo, cupos, *Iniciar sesión* y *Probar conexión*.
- Las etapas de IA corren en la misma cola en segundo plano que la transcripción: se pueden dejar corriendo con la app minimizada, y un límite de cupo de la suscripción las pausa en vez de hacerlas fallar.
- Capítulos, detección de momentos, selección de fotogramas, OCR, análisis visual.
- Resumen y guía paso a paso con capturas y enlaces a `t_ms`.
- Instrucciones de sesión: interpretación a plan, confirmación en la UI, salida personalizada y modo literal.
- Exportar a Markdown y HTML; DOCX para salidas personalizadas.

**Salida (videos de prueba):**

1. El locutor dice "hacemos esto" mientras cambia una opción en pantalla. La guía nombra la opción correcta, muestra la captura con el elemento resaltado y enlaza al instante.
2. Un video recorre con scroll un documento Word de 3 páginas con títulos, viñetas y una tabla. Con las instrucciones del ejemplo de la sección 1, Inkora reconstruye el documento con al menos un 98 % de caracteres correctos, la misma estructura, sin párrafos inventados y con los huecos marcados.
3. Sin ninguna API key configurada, el caso 1 sale igual con cada uno de los cuatro agentes con suscripción (Claude Code, Codex, OpenCode Go y Antigravity) y con un modelo local por el adaptador OpenAI-compatible. Ninguno deja archivos en el directorio de trabajo ni entradas en el historial del agente.

**Estado (2026-12-07):** completada, salvo el modelo local, que queda como **experimental**. El adaptador OpenAI-compatible y el modo solo local siguen en la app, marcados así en Ajustes, pero no se han probado con un análisis completo. Hecho:

- **Proveedores (`inkora-ai`):** los cuatro agentes con suscripción, OpenAI-compatible y Anthropic.
  - Los `.cmd` de npm se ejecutan directamente (`node script.js` o el `.exe`), sin `cmd.exe`, que fallaba con un `PATH` largo y alteraba los argumentos.
- **Análisis en segundo plano (`inkora-pipeline`):** una etapa *analyze* en la misma cola que la transcripción.
  - Si la transcripción falta, se encola antes.
  - Un límite de cupo pausa la etapa hasta la hora de reinicio. Si falta el proveedor o la sesión, queda esperando al usuario.
  - Pasos, reanudables: cambios en pantalla (fracción de píxeles sobre miniaturas de 128×72), plan de las instrucciones con confirmación, capítulos y momentos, una captura antes y otra después de cada momento con OCR de Windows y el elemento marcado en rojo, resumen, guía y salidas personalizadas o literales.
  - Las salidas literales (un documento mostrado en pantalla) se copian en cuatro etapas, guardadas tras cada paso:
    1. *Capturas:* extracción y OCR en paralelo de un fotograma por segundo mientras la pantalla cambia. Una llamada con imágenes ubica el documento en pantalla, sin navegador, reglas ni videollamada. De los fotogramas con líneas nuevas allí se deja uno por pantalla (si casi todo lo nuevo sigue en el siguiente, se salta). Los que muestran otra ventana u otro documento se apartan por grupos de 12 en miniatura, cuatro grupos a la vez. El resto se recorta al documento.
    2. *Lectura en ramas:* las capturas se reparten en hasta cuatro tramos seguidos, cortados donde hay más tiempo sin cambios, y cada tramo lo copia un modelo con visión a la vez que los demás, en tandas de 4 y en Markdown (títulos, listas, tablas, código y figuras recortadas como imágenes). Cada tanda recibe solo la parte de su copia que le toca (los títulos, lo que coincide con su OCR y el final), no todo. El OCR va como pista de cifras y códigos.
    3. *Unión y revisión:* un modelo con todas las ramas a la vista las une en el orden del documento original, deja una versión de cada bloque, quita repeticiones y restos de la interfaz, corrige errores evidentes de lectura y apunta las dudas. Si todo no cabe en una llamada, se revisa por partes en el orden de las ramas.
    4. *Dudas:* cada duda se mira otra vez en las capturas de donde salió, varias llamadas a la vez; lo que no se lee queda con `[?]`.

    En *Qué modelo hace qué*, *Leer documentos de la pantalla* hace la lectura, *Comprobaciones rápidas en la pantalla* hace las preguntas cortas con imágenes (dónde está, qué capturas sirven y las dudas; basta un modelo rápido) y *Revisar documentos copiados* la unión. *Rehacer este* en el selector de salidas repite solo ese resultado, aunque los prompts hayan cambiado desde el análisis.
  - Formato de las salidas: los tiempos van discretos, por defecto solo en los títulos (*Ajustes → Privacidad, pantalla y documentos → Tiempos en los documentos*: en los títulos, en cada punto o ninguno). Los prompts llevan una guía de estilo (lo importante primero, párrafos cortos, listas y tablas cuando toca, nada de tiempos dentro del texto) y, al mostrar o exportar, un repaso local convierte en código, tabla o lista lo que llegó como texto y une listas partidas.
  - Las plantillas están en `crates/inkora-pipeline/prompts/`.
- **Exportación (`inkora-export`):** Markdown con carpeta de capturas, HTML autocontenido (tema claro y oscuro) y DOCX, con enlaces `inkora://sesion/<id>?t=<ms>` a cada instante.
- **App:**
  - Pestaña *IA* con estado y controles (analizar, detener, reintentar, volver a analizar), tarjeta para confirmar el plan, selector de salidas y documento con capturas y tiempos que saltan en el video.
  - Pantalla *Ajustes de IA*: detección de los CLIs con versión y sesión, *Iniciar sesión*, modelo (con la lista del proveedor), esfuerzo, URL y clave, *Probar conexión*, proveedor predeterminado, modo solo local e idioma del OCR. La página *Qué modelo hace qué* asigna proveedor, modelo y esfuerzo a cada tarea; sirve para repartir el trabajo entre varias suscripciones o para usar, con una sola, un modelo potente en capítulos y momentos y uno rápido en las capturas.

Criterios de salida:

1. Cumplido con la prueba de extremo a extremo (`crates/inkora-pipeline/tests/analysis.rs`, video de `scripts/fixtures/cambio-opcion.mjs`). Los cuatro agentes nombran «Frecuencia de copia · Cada hora», marcan la captura y enlazan al instante del cambio:

   | Agente | Tiempo |
   |---|---|
   | Claude Code (sonnet) | ~30 s |
   | Codex | 35 s |
   | OpenCode Go | 71 s |
   | Antigravity | 93 s |

   También pasa repartiendo las tareas: Codex para capítulos y momentos, Claude Code con haiku para las capturas y con sonnet para resumen y guía (`INKORA_TEST_TASKS`); el registro de llamadas confirma a quién fue cada una. En la app, la guía se ve con la captura marcada y el tiempo salta en el video.
2. Comprobado con un documento sintético de 3 páginas desplazado con scroll (`scripts/fixtures/documento-desplazado.mjs`): 99,96 % de caracteres correctos, 29 de 29 párrafos y huecos marcados cuando el paso es demasiado grande.

   Esa medida era del cosido por OCR, que en una reunión real sacaba un texto ilegible: mezclaba los participantes de la videollamada, otras ventanas y líneas sueltas, y solo funcionaba bajando. Por eso la salida literal pasó a las cuatro etapas con visión. Probada con una reunión real de 40 minutos en la que se mostraron un Word largo, una web, el correo y presentaciones:
   - 238 fotogramas con texto nuevo, de los que 122 eran del Word: en blanco y, al principio, una copia rellenada.
   - Los artículos 7 a 46 salen en orden, con 48 títulos, las respuestas y las 10 figuras de la copia rellenada, una tabla y huecos marcados donde no se mostró.
   - 61 llamadas a Claude Code (Opus 5.5), en unos 15 minutos.
   - Con las ramas en paralelo, el mismo documento sale en 8 minutos en vez de 15: capturas 118 s (antes 233), filtro 29 s (antes 98), lectura 136 s (antes 491, con la mitad de texto por llamada), unión 187 s (Codex con un solo bloque de 144 000 caracteres) y dudas 6 s. Quedan 71 títulos en orden, sin párrafos repetidos y con la copia rellenada integrada.
   - Para las comprobaciones rápidas, `examples/comparar_filtro.rs` compara modelos con las respuestas de una copia real. Con las 215 capturas de esa reunión, Sonnet 5.5 y Haiku 5.5 coinciden en todo con Opus (4,3 y 6,5 s por llamada). Los de OpenCode Go tardan de 10 a 23 s por llamada y dos de ellos apartan capturas del documento.
3. Cumplido para los cuatro agentes, sin API key. La parte del modelo local se aplaza (ver «Pendiente»).

Pendiente (no bloquea la fase 4):

- **Criterio 2 con un video real:** grabar un documento de Word real con una tabla. El documento sintético no tiene tablas.
- **Modelo local (experimental):** probar el caso 1 por el adaptador OpenAI-compatible con Ollama o LM Studio, que no están instalados en el equipo de desarrollo. Hasta entonces, el adaptador y el modo solo local se marcan como experimentales.
- **Cupos en Ajustes:** mostrar los cupos restantes.
- **Historial de los agentes:** comprobar a mano que no quedan entradas. Por diseño no deberían: `--no-session-persistence`, `--ephemeral`, la sesión de OpenCode se borra y se comprueba el directorio de Antigravity.
- **Enlaces `inkora://`:** registrar el protocolo en Windows para que abran la app.

### Fase 4 — Grabar dentro de Inkora

- `inkora-capture` sobre los resultados del spike S2.
- Selector de pantalla, ventana y audio de aplicación. Micrófono opcional.
- Preview, notas en vivo, pausa y reanudación, remux al terminar y paso automático al pipeline.
- Instrucciones para la IA en el diálogo de grabación (se pueden escribir antes o durante la grabación).
- Empaquetado de OBS con `xtask` y prueba en una máquina limpia.

**Salida:** instalo Inkora en un Windows limpio, grabo 5 minutos con pausas y notas, y al terminar la sesión se abre con las notas sincronizadas y el análisis en marcha.

### Fase 5 — Estudiar e interactuar

- Chat sobre la sesión con citas clicables.
- Demo guiada con hotspots y exportación a HTML autocontenido.
- Chat también con los agentes de suscripción, por el camino interactivo de cada uno, como en T3 Code (Claude Agent SDK o CLI en stream-json, `codex app-server`, sesión persistente de OpenCode, sesión ACP de `agy`).
- Otros agentes del registro ACP con un comando local.
- Adaptador Gemini por API.
- Asignación de proveedor por tarea, modo solo local y registro de envíos.
- Plantillas de instrucciones: guardar, editar y elegir al grabar o importar. Varias salidas personalizadas por sesión.

**Salida:** pregunto "¿qué comando usó para escanear puertos?" y la respuesta cita el instante correcto. La demo exportada se abre en un navegador sin Inkora.

### Fase 6 — Producto

- Instalador MSI firmado, actualizaciones, crash reports locales.
- Rendimiento con videos de 2 horas.
- Accesibilidad básica, tema claro y oscuro, i18n (español e inglés).
- Documentación de usuario y aviso de licencias de terceros.

## 10. Calidad y pruebas

- **Unitarias**: modelo de dominio, reloj de notas con pausas, selección de fotogramas, parseo de salidas del LLM.
- **Integración**: fixtures generados con FFmpeg (`testsrc` + tono + texto quemado en pantalla) para probar probe, extracción, escenas y OCR sin archivos pesados en el repo.
- **Proveedor simulado**: `MockProvider` con respuestas grabadas para probar el pipeline completo sin red.
- **Evaluación de IA**: un set de 3 a 5 grabaciones reales con los pasos esperados escritos a mano. Cada cambio de prompt o modelo se compara contra ese set con una rúbrica (pasos encontrados, comandos correctos, `t_ms` dentro de ±3 s).
- **Evaluación del modo literal**: videos generados a partir de documentos conocidos (DOCX o PDF abiertos y recorridos con scroll a distintas velocidades y zoom). Métricas: tasa de error de caracteres y de líneas frente al original, estructura (títulos y viñetas) y **texto inventado** (líneas del resultado que no están en el original), que debe ser cero.
- **Interpretación de instrucciones**: casos de prueba con textos de instrucciones y el `plan_json` esperado (objetivo, tipo de salida, fidelidad).

## 11. Riesgos y mitigaciones

| Riesgo | Mitigación |
|---|---|
| GPUI cambia su API o no tiene un widget necesario | `rev` fijado, actualizaciones deliberadas, `gpui-component` para lo básico, UI aislada del resto de crates. La migración al repo oficial `zed-industries/gpui` queda como tarea explícita cuando publique su primer release. |
| Video dentro de GPUI | Spike S1 antes de todo lo demás. Plan B: ventana hija nativa para el reproductor. |
| Empaquetar libobs | Grabación en fase 4, después de que importar ya funcione. Prueba en máquina limpia como criterio de salida. |
| Whisper lento en gama media | Modelo por defecto según la medición S3, GPU opcional, transcripción en segundo plano y por pista de micrófono. |
| Modelos visuales locales imprecisos | OCR como apoyo, confianza visible por paso, posibilidad de usar un proveedor en la nube solo para visión. |
| Modelos de un agente que no aceptan imágenes | Se repite sin imágenes y se recuerda el modelo como solo texto; la visión se asigna a otro proveedor. |
| Los CLIs de los agentes cambian sus opciones o protocolo | Versión mínima y probada por CLI con aviso, crate `agent-client-protocol` fijado, *Probar conexión*, pruebas con salidas grabadas y revisión de cómo lo resuelve T3 Code en ese momento. |
| Cupo de la suscripción agotado a mitad de un análisis | La etapa queda en pausa con el mensaje del agente y se reanuda después; lo ya generado se conserva. |
| Un agente intenta leer, escribir o ejecutar fuera de lo pedido | Directorio de trabajo aislado por etapa; sin herramientas (Claude), sandbox de solo lectura y sin MCP (Codex), permisos denegados salvo lectura (OpenCode), y comprobación de archivos escritos (Antigravity). |
| El modelo parafrasea, resume o inventa en modo literal | OCR como fuente de verdad, VLM solo para estructura y correcciones evidentes, verificación final contra el OCR, huecos marcados y fotograma fuente por párrafo. |
| Texto ilegible por resolución, compresión o scroll rápido | Mejor fotograma por posición, recorte a resolución completa, aviso al usuario con los instantes problemáticos. Recomendar en la grabación una resolución y un zoom mínimos cuando las instrucciones piden texto literal. |
| Instrucciones ambiguas o contradictorias | El plan interpretado se muestra antes de procesar; el usuario lo corrige. Las reglas del sistema (formato, citas, no inventar) prevalecen sobre las instrucciones. |
| Privacidad de lo grabado | Local por defecto, confirmación antes de enviar fotogramas, modo solo local. |
| Licencia GPL de libobs | Decisión pendiente (ver abajo) antes de la primera distribución. |

## 12. Decisiones pendientes

1. **Licencia.** libobs es GPL v2 o posterior y GPUI es Apache 2.0. Ambas son compatibles bajo **GPL-3.0-or-later**, que es la recomendación si Inkora se distribuye con libobs enlazado. Si se quiere código cerrado, la grabación tendría que hacerse sin libobs (por ejemplo, Windows Graphics Capture + WASAPI + Media Foundation directamente).
2. **Hardware mínimo** (GPU, RAM) para fijar el modelo Whisper y el modelo local por defecto.
3. **Primer proveedor en la nube** para la fase 3. Con los agentes con suscripción en la fase 3, la nube puede ir sin API key; queda decidir qué API por tokens entra primero (OpenAI por el adaptador compatible o Anthropic) y qué agente con suscripción es el predeterminado (propuesta: el que esté instalado y con sesión iniciada; si hay varios, Claude Code).
4. **Idiomas**: español como principal; confirmar si los resultados deben poder generarse en otro idioma que el del video.
5. **Importar: copiar o referenciar** el archivo original por defecto. Fase 1: se **referencia** siempre, con tamaño y huella (SHA-256 del tamaño + primer y último MiB). Falta decidir si se ofrece copiar.
6. **Exportar DOCX**: generarlo en Rust (por ejemplo `docx-rs`) o convertir el Markdown con Pandoc empaquetado.
