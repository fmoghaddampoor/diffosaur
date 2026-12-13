# Roadmap — Diffosaur

Stato aggiornato alla v1. Legenda: `[x]` fatto · `[~]` parziale · `[ ]` da fare.
I parziali sono spiegati nel README (sezione "Limiti noti della v1").

## Fase 1 — Core
- [x] Rust + egui + wgpu, rendering solo GPU (feature `glow`/OpenGL non abilitata)
- [x] Stesso codice per desktop nativo e browser (WebAssembly + trunk)
- [x] Vista unificata e side-by-side, toggle ben visibile
- [x] Tema stile GitHub Primer (light/dark/system), toolbar organizzata a gruppi, barra riepilogo "N changed files +X -Y", dialogo Settings modale (ricerca settings in alto, categorie Appearance/Diff/Shortcuts in elenco a sinistra, pannello settings a destra; ricerca salta/evidenzia il setting in qualsiasi categoria) da ingranaggio in alto a destra o Ctrl+,, Jump to file, header file con chevron e menu "..."
- [x] Tooltip su ogni pulsante/controllo (con scorciatoie; disabilitati spiegati)
- [x] Provider (Local/GitHub/GitLab/Azure DevOps) in un unico dropdown con icona in alto a destra; nessuna riga di pulsanti provider separata
- [x] Pannelli side-by-side ridimensionabili trascinando il divisore (20%-80%, Swap centrato con margine ai lati; nomi branch dentro l'intestazione di ciascun pannello, non sopra); sidebar file ridimensionabile e collassabile/espandibile; layout persistente
- [x] Tema chiaro/scuro/system (colori stile GitHub) in Settings → Appearance con icone grandi e ben visibili stile Octicon (sole disco+raggi, luna crescente piena, monitor; selezionato evidenziato, alto contrasto in entrambi gli stati), scorciatoia `T`, preferenze persistenti con il layout (mai token); Settings solo testo (niente icone su titolo, categorie Appearance/Diff/Shortcuts, righe o scorciatoie; restano le icone sole/luna/monitor del tema); Settings → Diff: dropdown custom View mode (Unified/Side-by-side), Context lines (3/10/25), Whitespace (Hide/Show whitespace) e Viewed files (Hide/Show viewed files) con valore a sinistra, chevron curato stile GitHub Primer in segmento discreto a destra con divisore (si capovolge da aperto, bordo accent), opzioni popup solo testo con selezionata evidenziata, etichetta+tooltip su ogni riga
- [x] Swap base/head con un click (icona ⇄ tra i campi, attiva solo con entrambi i branch; in side-by-side centrata tra i due pannelli; ri-esegue il confronto)
- [x] Lista file con statistiche +/-, click per singolo file (solo le sue modifiche); checkbox con icona "All files" accanto alla barra di ricerca per tutte le modifiche insieme (ricerca attiva in entrambe le modalità: su tutti i file o sul file mostrato), nessun duplicato nella sidebar
- [x] Filtro testuale per percorso file
- [x] Navigazione Prev/Next per diff (hunk): pulsanti Prev a sinistra e Next a destra sopra i pannelli, frecce, j/k; finiti gli hunk passa al file successivo/precedente, scroll e highlight dell'hunk corrente
- [x] Occhio "Viewed" per file (aperto con iride/pupilla/riflesso accent se visto, chiuso con palpebra curva+ciglia+piega muted se non visto; sidebar Tree/Flat e header file, click alterna), collasso/de-enfasi, progresso "n/m files viewed" (solo sidebar; conteggio nella striscia a sidebar collassata), nascondi/mostra viewed; posizione corrente "File x/y · Hunk x/y" una sola volta sopra i pannelli, Prev/Next disabilitati agli estremi con tooltip
- [x] Sidebar Tree/Flat: dropdown a destra nell'intestazione con menu checkbox (☑ attiva, icona+tooltip), scelta persistente; Tree con cartelle gialle piene con tab (chiuse da collassate, aperte con foglio che spunta e pannello frontale inclinato da espanse), indentazione fissa 20px/livello con guide verticali sotto la colonna chevron degli antenati e gomito verso la riga, colonne allineate (chevron/occhio 28px, icona cartella/file 24px, lettera di stato/spaziatore, nome allineato a pari profondità), cartelle collassabili, catene a figlio unico compattate, righe pulite senza numeri +/- (solo tooltip hover file/cartella: +aggiunte, -rimozioni, totale cambiate, contesto invariato mostrato, aggregati cartella, binari senza conteggi), righe appiattite in cache e virtualizzate (10.000 file); colori di stato in entrambe le modalità e nell'header file (aggiunto verde, modificato ambra, cancellato rosso, rinominato blu); filtro/hide-viewed/occhio/selezione/All files invariati in entrambe
- [x] Ultimi input ricordati: provider/repo/base/head e campi specifici di ogni provider ripristinati all'avvio, persistiti con layout/preferenze (scrittura con debounce + a chiusura); token mai persistiti
- [x] Autocomplete branch Local: suggerimenti `git branch -a` in dropdown icona+tooltip su base/head, filtro mentre scrivi, Su/Giù+Invio+Esc, cache con refresh a focus/apertura/Refresh/dopo fetch (mai per frame/tasto)
- [x] Compare primario (accento), disabilitato con tooltip che elenca gli input mancanti; Invio nei campi e Ctrl+Invio eseguono Compare
- [x] Audit UI completo: ingranaggio diretto a Settings, chip Sample/Patch, errori con icona+chiusura, stati vuoti con azioni, ricerca/filtro con cancellazione e Prev/Next match disabilitati senza match, header file a riga singola con percorso troncato+tooltip (niente overflow sull'altezza fissa virtualizzata), Settings responsive (elenco categorie a sinistra + pannello a destra, ricerca settings con salto/evidenziazione, colonna etichette allineata), anelli di focus tastiera, scorciatoie a lettera attive con pulsante a fuoco, contrasto palette (ambra, primario, gutter/hunk), Prev/Next icona sola su finestre strette
- [x] Diff di esempio incorporato all'avvio

## Fase 2 — Provider
- [x] Git locale: `git diff base...head` (branch locali e remote-tracking, es. `origin/feature`), fetch opzionale
- [x] GitHub: compare API (diff + commit), immagini e whole-file via contents API
- [x] GitLab: compare API, istanza self-hosted configurabile, immagini/whole-file via files raw
- [~] Azure DevOps: commits + changes via REST 7.1 (`diffs/commits` three-dot via `commonCommit`, `$top` esplicito oltre il default 100 con avviso di troncamento, rinomine via `originalPath`, contenuti/immagini/whole-file via `items` raw + `resolveLfs`), diff generati dai contenuti con `similar`, errori 401/403/404 distinti; implementato e testato con fixture sulle forme documentate, verifica live in attesa di org/PAT reali dell'utente
- [x] Token opzionali GitHub/GitLab/Azure PAT: solo in memoria di sessione, mai su disco/log
- [x] Lista commit stile Azure DevOps (hash breve, autore, data, oggetto, conteggio, tab Commits)
- [x] Click su un commit: carica il diff del singolo commit (genitore → commit; root gestito) per Local/GitHub/GitLab/Azure e sample (sottoinsieme plausibile); pulsante "All changes" con icona+tooltip per tornare al confronto completo; hash genitore/commit dentro i pannelli side-by-side, nessuno Swap in vista commit
- [x] Immagini PNG/JPEG/GIF/WebP/BMP: before/after side-by-side, slider, toggle; aggiunte/cancellate; placeholder se mancano i byte
- [x] Anteprima Markdown renderizzata (renderer leggero proprio) per file `.md`, toggle Diff/Preview
- [x] Whole-file e espansione contesto uniformi: contesto 3/10/25 per Local/GitHub/GitLab/Azure anche in vista singolo commit (GitHub/GitLab: contenuti base al merge-base/genitore + head scaricati una volta, in cache, diff rigenerato con `similar`; Azure riusa i contenuti già scaricati; sample/patch limitati al contesto nel patch); whole-file head (base per cancellati) da Local/GitHub/GitLab/Azure con riuso cache, ricostruito dagli hunk per sample/patch ed etichettato solo nel tooltip. Verifica live GitHub/GitLab non eseguita headless (test unitari su rigenerazione/URL/parsing)

## Fase 3 — Esperienza di lettura
- [x] Syntax highlighting leggero (Rust, TypeScript/JavaScript, Python, fallback generico)
- [x] Word-level diff sulle righe accoppiate
- [x] Selezione testo: modello proprio riga/colonna sulle celle del diff — drag multi-riga/hunk/file, unificata e side-by-side (solo lato trascinato finché il drag resta in un pannello, lineare tra pannelli se attraversa il divisore), All files/Single file, branch e singolo commit, whole-file; doppio click parola, triplo click riga, Shift+click estende, Ctrl/Cmd+C, Esc cancella, menu tasto destro "Copy selection"/"Copy line", autoscroll ai bordi della lista virtualizzata; O(1) per riga visibile, estrazione solo a fine drag/copia; limiti residui (preview Markdown/immagini fuori, autoscroll solo lista principale) documentati nel README
- [x] Evidenziazione delle altre occorrenze del testo selezionato
- [x] Ignora whitespace uniforme con semantica `git -w`: `-w` per git locale, rigenerazione dai contenuti (`WhitespaceMode::IgnoreAll`) per GitHub/GitLab/Azure, filtro sugli hunk per sample/patch; file solo-whitespace nascosti (rinomine/add/delete restano senza hunk), statistiche +/- ricalcolate, toggle in vista branch e singolo commit, CLI `--ignore-whitespace`/`-w` + `--context`, deep link e MCP `ignore_whitespace`/`context_lines`
- [x] Ricerca nel diff: conteggio match, highlight, prev/next con salto al match, in All files attraverso i file e in singolo file nel file mostrato; Ctrl+F in entrambe

## Fase 4 — Power
- [x] Drag & drop: file `.patch`/`.diff`, immagini, cartella repo (desktop); overlay durante il trascinamento
- [x] Diff enormi fluidi: righe virtualizzate (`show_viewport`, offset cache, ricerca binaria), lista file virtualizzata (`show_rows`, 10.000 file), statistiche/ricerca/filtro in cache, coppie e controparti pre-risolte; test di stress 2×50.000 righe e 10.000 file. Viste speciali solo per pochi file (whole-file virtualizzato con `show_rows`)
- [x] Icona su ogni pulsante/dropdown/menu + tooltip; niente testi di aiuto nell'UI; niente etichette Repo/Base/Head sui campi (icona+placeholder+tooltip); nomi branch dentro ciascun pannello side-by-side, mai ripetuti sopra i pannelli o in toolbar
- [~] Apri in VS Code: `code -g path:line` in locale desktop; link github.dev per GitHub; Web IDE GitLab per GitLab (nessuna route vscode.dev; vista file in vista commit); link vscode.dev (forma prefisso Azure Repos) per Azure; etichetta/tooltip nominano la destinazione, URL coperti da test unitari, apertura live non verificata headless
- [x] Scorciatoie tastiera modificabili: click sul chip in Settings → Shortcuts → "Press a key…" → prossima combinazione (Ctrl/Cmd/Alt/Shift) salvata e persistente con il layout (mai token), Esc annulla, conflitti con altre scorciatoie (o fisse) spiegati sotto la riga senza salvare, Reset subito accanto al chip modificato (prima dell'etichetta) e Reset all shortcuts in fondo; modificabili Ctrl+, Settings, T tema, U/S vista, j/k Next/Previous (frecce Giù/Su sempre attive), Ctrl+F ricerca, Ctrl+Invio Compare; fisse con tooltip Invio campi/ricerca, Giù/Su suggerimenti branch, Ctrl/Cmd+C copia, Esc; ricerca settings per testo tasti correnti, tooltip/placeholder aggiornati ai tasti correnti
- [x] Stato "viewed" persistente (file locale desktop / localStorage web; mai token)

## Fase 5 — Integrazione AI tool
- [x] CLI `compare` per local/GitHub/GitLab/Azure, `--patch`, `--theme dark|light|system`, `--view`, `--context 3|10|25`, `--ignore-whitespace`/`-w` (anche deep link web; sovrascrivono le preferenze salvate solo se specificati)
- [x] CLI `--summary` headless: JSON su stdout senza GUI, conteggi +/- per tutti i provider (Azure: contenuti per-file scaricati e diff generato localmente; `truncated: true` se Azure tronca la lista)
- [x] CLI `--help`
- [x] Server MCP su stdio (`diffosaur mcp`): `compare_branches`, `open_diff`, entrambi con `context_lines`/`ignore_whitespace`
- [x] Deep link web: `?provider=github&repo=owner/repo&base=main&head=feature&theme=dark&view=split`
- [x] Snippet di configurazione MCP per Claude Code, Codex, Antigravity, Orca (nel README)
