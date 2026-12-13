# Roadmap — Diffosaur

Stato aggiornato alla v1. Legenda: `[x]` fatto · `[~]` parziale · `[ ]` da fare.
I parziali sono spiegati nel README (sezione "Limiti noti della v1").

## Fase 1 — Core
- [x] Rust + egui + wgpu, rendering solo GPU (feature `glow`/OpenGL non abilitata)
- [x] Stesso codice per desktop nativo e browser (WebAssembly + trunk)
- [x] Vista unificata e side-by-side, toggle ben visibile
- [x] Tema stile GitHub Primer (light/dark), toolbar organizzata a gruppi, barra riepilogo "N changed files +X -Y", menu Diff settings, Expand/Collapse all, Jump to file, header file con chevron e menu "..."
- [x] Tooltip su ogni pulsante/controllo (con scorciatoie; disabilitati spiegati)
- [x] Provider (Local/GitHub/GitLab/Azure DevOps) in un unico dropdown con icona in alto a destra; nessuna riga di pulsanti provider separata
- [x] Pannelli side-by-side ridimensionabili trascinando il divisore (20%-80%, Swap centrato con margine ai lati; nomi branch dentro l'intestazione di ciascun pannello, non sopra); sidebar file ridimensionabile e collassabile/espandibile; layout persistente
- [x] Tema chiaro e scuro (colori stile GitHub), toggle
- [x] Swap base/head con un click (icona ⇄ tra i campi, attiva solo con entrambi i branch; in side-by-side centrata tra i due pannelli; ri-esegue il confronto)
- [x] Lista file con statistiche +/-, click per singolo file (solo le sue modifiche); dropdown con icona "All files / Single file" accanto alla barra di ricerca per tutte le modifiche insieme (ricerca disabilitata in All files), nessun duplicato nella sidebar
- [x] Filtro testuale per percorso file
- [x] Navigazione Prev/Next per diff (hunk): pulsanti Prev a sinistra e Next a destra sopra i pannelli, frecce, j/k; finiti gli hunk passa al file successivo/precedente, scroll e highlight dell'hunk corrente
- [x] Occhio "Viewed" per file, collasso/de-enfasi, progresso "n/m files viewed", nascondi/mostra viewed
- [x] Diff di esempio incorporato all'avvio

## Fase 2 — Provider
- [x] Git locale: `git diff base...head` (branch locali e remote-tracking, es. `origin/feature`), fetch opzionale
- [x] GitHub: compare API (diff + commit), immagini e whole-file via contents API
- [x] GitLab: compare API, istanza self-hosted configurabile, immagini/whole-file via files raw
- [~] Azure DevOps: commits + changes via REST 7.1, diff generati dai contenuti con `similar`, immagini via items; da verificare end-to-end con org/PAT reali (test unitari sulle fixture JSON)
- [x] Token opzionali GitHub/GitLab/Azure PAT: solo in memoria di sessione, mai su disco/log
- [x] Lista commit stile Azure DevOps (hash breve, autore, data, oggetto, conteggio, tab Commits)
- [x] Click su un commit: carica il diff del singolo commit (genitore → commit; root gestito) per Local/GitHub/GitLab/Azure e sample (sottoinsieme plausibile); pulsante "All changes" con icona+tooltip per tornare al confronto completo; hash genitore/commit dentro i pannelli side-by-side, nessuno Swap in vista commit
- [x] Immagini PNG/JPEG/GIF/WebP/BMP: before/after side-by-side, slider, toggle; aggiunte/cancellate; placeholder se mancano i byte
- [x] Anteprima Markdown renderizzata (renderer leggero proprio) per file `.md`, toggle Diff/Preview
- [~] Whole-file e espansione contesto: contesto 3/10/25 per git locale (e generazione Azure); whole-file da local/GitHub/GitLab/Azure, ricostruito dagli hunk per sample/patch (drag & drop / CLI `--patch`)

## Fase 3 — Esperienza di lettura
- [x] Syntax highlighting leggero (Rust, TypeScript/JavaScript, Python, fallback generico)
- [x] Word-level diff sulle righe accoppiate
- [~] Selezione testo: drag (anche multi-riga tra label egui), doppio click parola, Ctrl/Cmd+C, menu tasto destro "Copy line"; limiti egui documentati nel README
- [x] Evidenziazione delle altre occorrenze del testo selezionato
- [~] Ignora whitespace: `-w` per git locale; filtro coppie whitespace-only per gli altri provider
- [x] Ricerca nel diff: conteggio match, highlight, prev/next con salto al file

## Fase 4 — Power
- [x] Drag & drop: file `.patch`/`.diff`, immagini, cartella repo (desktop); overlay durante il trascinamento
- [x] Diff enormi fluidi: righe virtualizzate (`show_viewport`, offset cache, ricerca binaria), lista file virtualizzata (`show_rows`, 10.000 file), statistiche/ricerca/filtro in cache, coppie e controparti pre-risolte; test di stress 2×50.000 righe e 10.000 file. Viste speciali solo per pochi file (whole-file virtualizzato con `show_rows`)
- [x] Icona su ogni pulsante/dropdown/menu + tooltip; niente testi di aiuto nell'UI; niente etichette Repo/Base/Head sui campi (icona+placeholder+tooltip); nomi branch dentro ciascun pannello side-by-side, mai ripetuti sopra i pannelli o in toolbar
- [~] Apri in VS Code: `code -g path:line` in locale desktop; link github.dev per GitHub; altri provider non supportati
- [x] Scorciatoie tastiera: j/k/frecce hunk/file, u/s vista, t tema, Ctrl+F ricerca
- [x] Stato "viewed" persistente (file locale desktop / localStorage web; mai token)

## Fase 5 — Integrazione AI tool
- [x] CLI `compare` per local/GitHub/GitLab/Azure, `--patch`, `--theme`, `--view`
- [x] CLI `--summary` headless: JSON su stdout senza GUI (Azure: senza conteggi +/-)
- [x] CLI `--help`
- [x] Server MCP su stdio (`diffosaur mcp`): `compare_branches`, `open_diff`
- [x] Deep link web: `?provider=github&repo=owner/repo&base=main&head=feature&theme=dark&view=split`
- [x] Snippet di configurazione MCP per Claude Code, Codex, Antigravity, Orca (nel README)
