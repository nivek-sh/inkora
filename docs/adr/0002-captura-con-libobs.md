# ADR 0002: Captura con libobs desde Rust

- Estado: aceptada
- Fecha: 2026-12-06

## Contexto

Inkora graba pantalla o ventana con su audio. El plan elige `libobs` (motor de OBS Studio) integrado, no OBS instalado aparte. Falta decidir cómo llamarlo desde Rust y comprobar pausa, pistas separadas y codificación por hardware.

## Opciones consideradas

1. **`libobs-rs`** (`libobs-simple` 9.0.1 + `libobs-wrapper` 10.0.2, OBS 32.1.0): bindings mantenidos, envoltorio seguro, selección automática de codificador y `cargo-obs-build` / `libobs-bootstrapper` para obtener los binarios firmados de OBS.
2. Bindings propios con `bindgen` sobre una versión fija de OBS.

## Mediciones

Equipo: i5-12600K, RTX 4060 Ti, Windows 11. Runtime OBS 32.1.0 descargado con `cargo obs-build build --out-dir target/release`.

```text
cargo run -p s2-capture --release -- 6
```

Monitor principal (DXGI) + audio del sistema (`wasapi_output_capture`) + micrófono (`wasapi_input_capture`), mezcla 0 = todo, mezcla 1 = sistema, mezcla 2 = micrófono. Secuencia: 6 s grabando, 3 s en pausa, 6 s grabando.

| Resultado | Valor |
|---|---|
| Inicio de libobs | 0,4–1,6 s |
| Codificador elegido | `obs_nvenc_h264_tex` (NVENC), sin fallbacks |
| Pistas en el MKV | 1 video H.264 + 3 audio AAC |
| Duración esperada sin pausa / real | 12,000 s / 12,033 s |
| Pausa soportada | sí: la pausa no queda en el archivo |
| Notas con `RecordingClock` | 3 000 ms y 9 000 ms (antes y después de la pausa), coherentes con la duración |
| Audio del sistema (tono de prueba) | pistas 1 y 2 con señal, pista 3 en silencio |
| Runtime OBS junto al exe | ~96 MB sin optimizar (DLLs + `obs-plugins` + `data`) |

**Micrófono:** en la primera corrida no había micrófono conectado (`Device 'default' failed to start`). Con el micrófono Realtek conectado, una grabación de 10 s + pausa 3 s + 10 s dio la pista 3 (solo micrófono) con `max_volume` de **−12,7 dB** y una duración de 20,033 s frente a 20,002 s esperados.

## Decisión

Usar **`libobs-rs`** con la versión de OBS fijada por el crate (32.1.0). Escribir bindings propios no aporta nada mientras el envoltorio cubra fuentes, mezclas, pausa e informes de codificador.

- `RecordingClock` (en `inkora-core`) es la fuente de `t_ms` para las notas en vivo.
- WASAPI se configura con `device_id = "default"`.

## Consecuencias

- La versión de OBS la marca `libobs-rs`; actualizar OBS implica actualizar los crates.
- Para distribuir: copiar el runtime que deja `cargo-obs-build` (podando PDBs, Qt y plugins no usados) o descargarlo en el primer uso con `libobs-bootstrapper`. Decidir en la fase 4 junto con la prueba en Windows limpio.
- Pendiente para la fase 4: captura de ventana con audio de la aplicación (`wasapi_process_output_capture`, disponible vía `WindowCaptureSourceBuilder::set_capture_audio`) y preview.
