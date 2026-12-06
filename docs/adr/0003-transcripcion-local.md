# ADR 0003: Transcripción local con whisper.cpp

- Estado: aceptada (revisar backend GPU no-NVIDIA en fase 2)
- Fecha: 2026-12-06

## Contexto

La transcripción es local por diseño. Hay que elegir modelo por defecto y backend, y saber si un equipo de gama media lo hace en tiempo razonable.

## Opciones consideradas

- Modelos: `ggml-small` (488 MB) y `ggml-large-v3-turbo-q5_0` (574 MB).
- Backends de `whisper-rs` 0.16: CPU, CUDA, Vulkan.

## Mediciones

Equipo: i5-12600K (16 hilos), 32 GB, RTX 4060 Ti 8 GB, Windows 11, CUDA 13.5. Audio: 10 min de un audiolibro LibriVox en español (*Tormento*, cap. 2, dominio público), decodificado con FFmpeg a 16 kHz mono. Muestreo *greedy*.

```text
[S3_PROMPT="…"] cargo run -p s3-whisper --release [--features cuda] -- <modelo> <audio> es
```

| Modelo | Backend | Transcripción de 10 min | RTF | Segmentos |
|---|---|---|---|---|
| small | CPU, 16 hilos | 666 s (11 min) | 1,11 | 95 |
| small | CUDA | **13,4 s** | 0,022 | 95 |
| large-v3-turbo-q5_0 | CUDA | **13,8 s** | 0,023 | 39 |
| large-v3-turbo-q5_0 + *initial prompt* | CUDA | **13,9 s** | 0,023 | 63 |

Calidad (mismo pasaje):

- **small**: buena puntuación y mayúsculas, pero errores de palabras («se hactaba», «despogos», «decir a menos»).
- **turbo sin prompt**: palabras correctas («se jactaba», «despojos», «decir ameno») pero **sin mayúsculas ni puntuación** y omite el inicio (≈10 s).
- **turbo con prompt** («…transcripción en español, con mayúsculas, tildes y puntuación correctas.»): palabras correctas **y** puntuación. Sigue omitiendo la intro de ≈10 s y un número («1867»); segmentos de hasta 23 s.

VRAM del modelo turbo: 573 MB. Carga: 0,5–2,9 s.

## Decisión

- **Modelo por defecto: `large-v3-turbo-q5_0`** con un *initial prompt* en el idioma de la sesión.
- **Backend: CUDA en NVIDIA**. En equipos sin GPU NVIDIA: evaluar Vulkan en la fase 2; en CPU pura, `small` o menor y avisar que tardará aproximadamente lo que dura el audio.
- Descargar modelos en el primer uso y verificar SHA256 (los de Hugging Face publican el hash LFS; ambos modelos coincidieron).

## Consecuencias

- **Tamaño de distribución con CUDA**: `cudart64_13.dll` (0,5 MB) + `cublas64_13.dll` (55 MB) + `cublasLt64_13.dll` (**499 MB**). Conviene un instalador o descarga opcional del "paquete GPU NVIDIA", no incluirlo siempre.
- Los segmentos largos de turbo empeoran la sincronía fina: en la fase 2 activar timestamps por token/palabra y limitar la longitud de segmento.
- Las omisiones al inicio y en números se mitigan con VAD y revisando huecos (zonas con voz sin texto) en la fase 2; agregar el caso al set de evaluación.
- Compilar con CUDA exige `CUDA_PATH_V13_5` en el entorno (MSBuild) y agrega ~6 min al primer build.
