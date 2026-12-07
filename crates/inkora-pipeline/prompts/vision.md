Momento de la sesión «{{title}}» en {{time}} ({{kind}}): {{moment_title}}.
{{moment_detail}}

Lo que se dice alrededor:
<transcripcion>
{{transcript}}
</transcripcion>

{{images}}

Texto leído en la captura de después, línea por línea con su número y posición (x, y en % del ancho y alto):
<ocr>
{{ocr}}
</ocr>
{{changed}}
Mirando la pantalla, identifica qué se hace en este momento:

- `element`: el nombre del control, opción, menú o campo que se usa, tal como aparece en pantalla; `null` si no se ve.
- `value`: el valor que queda seleccionado o escrito; `null` si no aplica.
- `description`: una frase con lo que se hace, nombrando el elemento.
- `lines`: los números de las líneas del OCR que muestran ese elemento (y su valor). Vacío si no está en el OCR.
- `found`: `false` si la pantalla no permite saber qué se hace.
