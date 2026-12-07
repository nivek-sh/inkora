El usuario dejó estas instrucciones para la sesión «{{title}}»:

<instrucciones>
{{brief}}
</instrucciones>

Duración de la grabación: {{duration}}.

Inkora siempre genera un resumen y, si hay acciones en pantalla, una guía paso a paso. Interpreta las instrucciones y conviértelas en un plan:

- `understanding`: las instrucciones reformuladas con precisión, en una o dos frases, para que el usuario confirme que las entendiste.
- `focus`: temas o partes en los que hay que fijarse.
- `ignore`: lo que hay que dejar fuera.
- `outputs`: resultados extra que pidan las instrucciones, aparte del resumen y la guía. Usa `kind: "literal"` cuando pidan copiar texto de la pantalla tal cual (un documento, un código, una tabla mostrada en pantalla), sin redactar ni resumir; `kind: "custom"` para cualquier otro documento (un acta, un informe, un correo, un checklist…). `instructions` dice qué debe contener; `start` y `end` acotan la parte de la grabación si las instrucciones lo indican (si no, `null`).
- `questions`: dudas reales que el usuario debería aclarar; vacío si no hay.
