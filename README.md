# Diffosaur 🦖

**A GPU-rendered diff viewer in Rust for humans and AI agents.**

Un visualizzatore di diff git in **Rust**, con interfaccia renderizzata
**interamente dalla GPU**, utilizzabile sia come app **desktop** sia nel
**browser** dallo stesso codice. Confronta due branch (locali o remoti)
in stile GitHub: vista unificata o side-by-side, tema chiaro/scuro,
lista file, commit, immagini before/after, anteprima Markdown e altro.
Funziona su **desktop e browser** e supporta **GitHub, GitLab, Azure DevOps e repository locali**.
Il repository pubblico sarà `fmoghaddampoor/diffosaur` (da creare: per ora il codice è solo locale).
La roadmap completa con lo stato di ogni funzione è in
[ROADMAP.md](ROADMAP.md).

## Perché è "solo GPU"

L'interfaccia è costruita con **egui** e renderizzata da **eframe con il
renderer `wgpu` soltanto**: la feature `glow` (OpenGL) non è abilitata
(vedi `Cargo.toml`). Ogni widget, testo, riga di diff, immagine e icona
viene tessellato da egui e disegnato da wgpu — Vulkan/Metal/DX12 sul
desktop, WebGPU nel browser (con fallback WebGL2 gestito da wgpu).
Non c'è nessun DOM, nessun canvas 2D del browser, nessuna UI nativa del
sistema operativo: ogni pixel che vedi è un triangolo disegnato dalla GPU.

## Avvio desktop

Requisiti: Rust stabile (installabile da <https://rustup.rs>) e `git`
nel PATH per la modalità locale.

```sh
cargo run            # build di debug
cargo run --release  # build ottimizzata
```

All'avvio viene mostrato un diff di esempio (con file Rust, Markdown e
un'immagine) così puoi provare subito vista unificata/side-by-side,
temi, occhio "Viewed", anteprima Markdown, slider immagini e tab Commits.

## Avvio nel browser (WebAssembly)

```sh
rustup target add wasm32-unknown-unknown
cargo install trunk        # una tantum
trunk serve                # http://127.0.0.1:8080
trunk build --release      # output statico in dist/
```

Nel browser non è possibile accedere a repository locali: usa GitHub,
GitLab, Azure DevOps oppure trascina un file `.patch`/`.diff` nella finestra.

### Deep link web

La build web legge i parametri dalla query string, così uno strumento AI
(o uno script) può aprire direttamente un confronto:

```
https://tuo-host/diffosaur/?provider=github&repo=owner/repo&base=main&head=feature&theme=dark&view=split&context=10&ignore_whitespace=1
```

Parametri: `provider` (`github|gitlab|azure`), `repo`, `base`, `head`,
`instance` (GitLab), `org`/`project` (Azure), `theme` (`dark|light|system`),
`view` (`unified|split`), `context` (`3|10|25`),
`ignore_whitespace` (`1|true|yes`).

## Confrontare due branch

Dropdown provider in alto a destra (icona + nome, chevron curato
stile GitHub Primer in un segmento discreto a destra con divisore;
opzioni solo testo, attiva evidenziata e con spunta): **Local /
GitHub / GitLab / Azure DevOps**. È lo stesso componente dropdown
generale usato ovunque (provider e Settings → Diff; il pulsante
dei suggerimenti branch ne
condivide segmento e chevron, con righe solo testo). I campi sotto hanno solo icona, placeholder e tooltip (niente etichette "Repo:"/"Base:"/"Head:"). Il pulsante **Swap** (icona ⇄ tra i campi base e head, attivo solo
quando entrambi i branch sono presenti; in vista side-by-side sta al
centro, tra i due pannelli) scambia base e head e ri-esegue il
confronto (non è mostrato per diff di esempio o da file `.patch` trascinato, che non hanno branch).

- **Local** (desktop): percorso del repo + ref base/head. Esegue
  `git diff base...head` (three-dot, come GitHub). I ref possono essere
  branch locali o remote-tracking, es. `main` vs `origin/feature`:
  è così che si confronta locale vs remoto. Con "git fetch first"
  aggiorna prima i ref remoti. I commit sono `git log base..head`.
  I campi base/head hanno **autocomplete dei branch**: pulsante
  dropdown con icona, segmento+chevron a destra e tooltip,
  suggerimenti solo testo (evidenziato quello scelto con la
  tastiera, spunta sul branch corrente) da `git branch -a` (locali e
  remote-tracking, es. `origin/feature`) filtrati mentre scrivi,
  frecce Su/Giù per scegliere, Invio per selezionare, Esc per
  chiudere e pulsante Refresh nel popup. La lista è in cache: git
  viene eseguito solo al focus/apertura del campo, al cambio di
  percorso repo (al focus successivo), al Refresh o dopo un
  "git fetch first", mai a ogni frame o tasto.
- **Compare** è il pulsante primario (accento): resta disabilitato,
  con tooltip che elenca cosa manca, finché gli input del provider
  non sono completi (nel browser, Local spiega che serve il desktop).
  Invio in un campo provider oppure Ctrl+Invio da ovunque esegue il
  confronto.
- **Ultimi input ricordati**: provider, repo, base/head e i campi
  specifici di ogni provider (istanza/progetto GitLab,
  org/project/repo Azure, "git fetch first") sono salvati con lo
  stato layout/preferenze e ripristinati all'avvio, così cambiare
  provider non perde i valori scritti. I token non sono mai salvati
  (vedi sotto); all'avvio viene comunque mostrato il diff di esempio
  e un avvio CLI/deep link sovrascrive i campi che specifica.
- **GitHub**: `owner/repo` + branch base/head, via compare API
  (`Accept: application/vnd.github.diff` per il diff, JSON per i commit).
  Per contesto espanso / ignora-whitespace scarica i contenuti
  base/head (contents API raw, lato base al merge-base
  `merge_base_commit`) e rigenera il diff in locale.
- **GitLab**: URL istanza (default `https://gitlab.com`, quindi anche
  self-hosted) + progetto `group/project` + base/head, via
  `GET /api/v4/projects/:id/repository/compare?from=…&to=…`.
  Per contesto espanso / ignora-whitespace scarica i contenuti
  base/head (files raw, lato base al merge-base via
  `repository/merge_base`) e rigenera il diff in locale.
- **Azure DevOps**: organization, project, repository, base/head.
  Usa la REST API 7.1 (`diffs/commits` con `diffCommonCommit=true` e
  `$top` esplicito — il default documentato è 100 cambiamenti — per i
  file cambiati, `commits` per la lista commit, `items` con
  `Accept: application/octet-stream` e `resolveLfs=true` per i
  contenuti) e genera il diff unificato localmente dai contenuti
  merge-base (`commonCommit`)/target (crate `similar`), quindi
  three-dot come git locale/GitHub; rinomine via `originalPath`,
  immagini/binari come entry binarie, e avviso se Azure tronca
  comunque la lista (`allChangesIncluded: false`). **Nota:**
  implementato sulle forme documentate dell'API 7.1 e testato con
  fixture JSON (parsing compare/commit/per-commit, URL, errori),
  ma non ancora verificato end-to-end con un'organizzazione/PAT
  reali: la verifica live resta in attesa di org/PAT dell'utente.
- **Drag & drop**: **trascina** un file `.patch`/`.diff`, un'immagine, o
  (desktop) la cartella di un repo nella finestra. (La modalità
  "incolla diff" non c'è più nella GUI; da CLI/MCP resta `--patch` /
  `open_diff` per gli strumenti AI.)

### Token per repository privati (opzionali)

I repo pubblici funzionano senza token. Per quelli privati puoi inserire
un token nel campo dedicato: viene tenuto **solo in memoria per la
sessione**, mai scritto su disco, nei log o in questo README, e non è
accettato da riga di comando (per non finire in cronologia shell/processi).

- **GitHub**: fine-grained PAT con permesso *Contents: Read-only* sul
  repo (Settings → Developer settings → Personal access tokens →
  Fine-grained tokens). Inviato come `Authorization: Bearer …`.
- **GitLab**: Personal Access Token con scope `read_api` (o
  `read_repository`) (User settings → Access tokens). Inviato come
  header `PRIVATE-TOKEN`.
- **Azure DevOps**: PAT con scope *Code: Read* (User settings →
  Personal access tokens). Inviato come Basic auth con username vuoto.

Errori 401/403/404 mostrano messaggi distinti e specifici per
provider (per Azure: PAT non valido/scaduto vs scope *Code: Read* o
accesso mancante vs org/project/repo/branch non trovato o non
visibile al PAT; i repo privati senza token valido danno spesso 404),
con il messaggio `message` restituito dall'API quando presente.
Per il `--summary` headless su repo privati (anche Azure), imposta la
variabile d'ambiente `DIFFOSAUR_TOKEN`.

## Funzioni principali

- **Stile cute Diffosaur**: palette chiara/scura morbida con accento
  verde Diffosaur (niente blu GitHub), bordi delicati, verde/rosso diff
  e highlight di parola più forte; angoli arrotondati 10px, più spazio
  bianco, icone più grandi e morbide, logo dinosauro sorridente,
  file selezionato a pillola, barra di progresso viewed morbida e
  stati vuoti con il dinosauro, header file su barra subtle con chevron di
  collasso, statistiche +/-, occhio Viewed e menu "..." (copia path,
  apri in VS Code/Web IDE, whole file, mark viewed). È un viewer: niente
  funzioni social GitHub (approve/review/merge).
- **Una sola barra superiore**: logo dinosauro, titolo, tab
  Diff/Commits, campi repo/branch del provider scelto, **Compare**
  primario, ricerca nel diff, **dropdown provider** (Local/GitHub/
  GitLab/Azure DevOps: icona+nome nel campo chiuso, chevron in
  segmento a destra, opzioni solo testo con spunta sull'attivo e
  tooltip) e ingranaggio **Settings** (Ctrl+, apre Settings); va a
  capo su una seconda riga solo quando la finestra è stretta, senza
  controlli duplicati. Sotto, una riga sottile di riepilogo con chip
  Sample/Patch quando rilevante, "N changed files with +X additions and
  -Y deletions", ricerca nel diff (con
  pulsante di cancellazione e Prev/Next match disabilitati senza
  match). Nessun pulsante Load sample: il diff di esempio è solo quello interno mostrato al primo avvio. Tema, vista, whitespace e contesto stanno
  solo in Settings, senza duplicati nelle barre. Errori con icona e
  pulsante di chiusura; stati vuoti (nessun file, nessun commit,
  filtro senza match) con le azioni che li risolvono.
- **Tooltip ovunque**: ogni pulsante/controllo spiega cosa fa al passaggio
  del mouse, con scorciatoia da tastiera quando esiste; i controlli
  disabilitati (es. Swap senza entrambi i branch) spiegano perché.
- **Pannelli ridimensionabili**: trascina il divisore tra i pannelli
  side-by-side (20%-80%, doppio click per 50/50; lo Swap resta centrato
  sul divisore, con margine ai lati) e il bordo della lista
  file; la lista file si può anche collassare/espandere con « / ».
  Rapporto split, larghezza e stato collassato della sidebar sono
  persistenti insieme alle preferenze di Settings (tema, vista, hide
  whitespace, contesto, hide viewed; file locale / localStorage; mai
  token).
- **Vista unificata / side-by-side** da Settings → Diff
  (scorciatoie `U`/`S`); numeri di
  riga vecchi/nuovi, righe verdi/rosse stile GitHub. In side-by-side i
  pannelli occupano la larghezza visibile e le righe lunghe vengono
  tagliate dentro il proprio pannello.
- **Settings** (ingranaggio in alto a destra, o Ctrl+,):
  dialogo modale stile GitHub, **solo testo** (niente icone su
  titolo, categorie, righe o scorciatoie), con **ricerca dei
  settings** in alto e categorie in un **elenco a sinistra**
  (**Appearance**, **Diff**, **Shortcuts**: etichetta di testo,
  categoria selezionata evidenziata, tooltip); a destra il
  pannello con i settings modificabili della categoria scelta:
  **Appearance** (tema Light/Dark/System, pulsanti con icone
  grandi e ben visibili — sole con disco e raggi, luna crescente,
  monitor — selezionato evidenziato), **Diff** (dropdown
  **View mode** Unified/Side-by-side, dropdown **Context lines**
  3/10/25, dropdown **Whitespace** (Hide/Show whitespace) e
  dropdown **Viewed files** (Hide/Show viewed files): tutti con lo
  stesso componente dropdown generale dell'app — valore a sinistra
  e chevron curato stile GitHub Primer in un segmento discreto a
  destra separato da un divisore (si capovolge da aperto, bordo
  accent), opzioni del popup solo testo con la selezionata
  evidenziata), **Shortcuts**
  (elenco completo solo testo, es. `T — Toggles dark/light`,
  `Ctrl+, — Open Settings`; **click sul chip di una scorciatoia
  per cambiarla**: il chip mostra "Press a key…" e la prossima
  combinazione di tasti — con Ctrl/Cmd, Alt, Shift — viene
  salvata, Esc annulla, un conflitto con un'altra scorciatoia
  viene spiegato sotto la riga senza salvare; pulsante **Reset**
  subito accanto al chip modificato (prima dell'etichetta
  dell'azione) e **Reset all shortcuts** in fondo per tornare ai
  default. Modificabili: Open Settings, tema, vista
  Unified/Side-by-side, Next/Previous (le frecce Giù/Su restano
  sempre attive come seconda scorciatoia), Find e Compare.
  Fisse, con tooltip che spiega perché: Invio nei campi/ricerca,
  Giù/Su nei suggerimenti branch, Ctrl/Cmd+C copia, Esc. Le
  scorciatoie personalizzate sono persistenti con il layout e
  la ricerca settings le trova per il testo dei tasti correnti;
  tooltip e placeholder in tutta l'app mostrano i tasti
  correnti). Scrivendo nella ricerca si salta al
  primo setting corrispondente in qualsiasi categoria (match
  evidenziati; click su un risultato o Invio per saltare). Ogni
  controllo ha etichetta e tooltip, senza testi di aiuto; righe
  con colonna etichette allineata e larghezza del dialogo
  adattata alla finestra (elenco più stretto e righe a capo su
  finestre strette, niente overflow). Le preferenze
  sono persistenti (mai il testo di ricerca) e un avvio CLI/deep link
  le sovrascrive solo se le specifica esplicitamente.
- **Lista file** pulita (niente numeri +/- sulle righe: stanno solo
  nel tooltip al passaggio del mouse, con aggiunte, rimozioni, totale
  righe cambiate e righe di contesto invariate mostrate; aggregati
  anche per cartella, binari segnalati senza conteggi), filtro per percorso,
  campo **Jump to file** (con pulsante di cancellazione), click per
  un singolo file o tutti. A destra nell'intestazione della sidebar,
  il **pulsante Options** (testo Options e chevron a destra nel
  segmento, come gli altri dropdown; il tooltip dice la modalità
  corrente) apre un menu allineato esattamente al suo bordo
  sinistro, con la voce
  **File view** e freccia di sottomenu: passando sopra o cliccando
  si apre il sottomenu **Tree**/**Flat** (solo testo, attiva
  evidenziata e con spunta, tooltip ciascuna) che sceglie la vista: **Tree** raggruppa
  per cartella (cartelle gialle piene con tab: chiuse da collassate,
  aperte con foglio che spunta da espanse; indentazione fissa di
  20px per livello con guide verticali e gomito verso la riga,
  colonne allineate chevron/occhio 28px, icona cartella/file 24px,
  lettera di stato e nome; cartelle collassabili, catene di cartelle
  a figlio unico compattate tipo `src/ui`, conteggio file per
  cartella nel tooltip) e **Flat**
  non mostra nessuna cartella: una riga per file con il suo
  indirizzo completo, parte di directory in muted e nome file in
  colore normale (es. `src/ui/` muted + `app.rs`), così si sa
  sempre da dove viene il file; il tooltip ripete il percorso
  completo con i conteggi delle righe. Il pannello Files è
  integrato nell'app: stesso sfondo canvas del diff, divisore
  verticale di 1px a destra (è anche la maniglia di
  ridimensionamento), margini 12x8 come il pannello centrale e
  striscia di intestazione (Files + pulsante opzioni ⋯ + collasso,
  controlli da 28px) allineata in alto e in basso con la striscia
  Prev/Next sopra il diff; su finestre strette la sidebar è al
  massimo il 45% della larghezza e l'intestazione si adatta senza
  andare a capo. Anche la barra in alto è un unico sistema:
  titolo, tab Diff/Commits, dropdown provider
  (Local/GitHub/GitLab/Azure DevOps) e ingranaggio Settings sono
  tutti alti 28px, distanziati di 8px, con gli stessi margini
  laterali di 12px di sidebar e diff. La scelta è
  persistente; entrambe le modalità sono virtualizzate (righe
  appiattite in cache, ricostruite solo quando cambiano diff, filtro,
  hide-viewed, viewed, raggruppamento o cartelle collassate: 10.000
  file restano fluidi) e rispettano filtro Jump to file (le cartelle
  si espandono per mostrare i match, quelle vuote spariscono),
  hide-viewed, occhio Viewed, selezione e File diff mode (Options > File diff mode).
  In entrambe le modalità lettera e icona file hanno il **colore di
  stato**: aggiunto verde, modificato ambra/giallo, cancellato rosso,
  rinominato blu (stessi colori nell'header del file nel diff).
  Pulsanti **Prev** (a sinistra) e **Next** (a destra) sopra i
  pannelli: ogni pressione salta al diff (hunk) successivo/precedente
  nel file, scorrendo la vista, e finiti gli hunk passa al file
  successivo/precedente (frecce, `j`/`k`); hunk corrente evidenziato.
  Prev/Next si disabilitano al primo/ultimo stop con tooltip che lo
  spiega, e accanto a Next la **posizione corrente** ("File 3/14 ·
  Hunk 2/5", compatta su finestre strette) è mostrata una sola volta:
  il progresso Viewed sta solo nella sidebar (o, a sidebar collassata,
  come conteggio nella striscia), la posizione solo sopra i pannelli.
- **Selezione file**: nel menu **Options** del pannello Files, sotto
  File view Tree/Flat, un unico sottomenu **File diff mode** con due
  voci solo testo — **Show all files diff** e **Show single file
  diff** (attiva con spunta ed evidenziazione) — sceglie la modalità:
  tutti i file insieme nello stesso diff, oppure un solo file.
  Cliccare un file nella lista passa a Show single file diff; Show
  all files diff cancella la selezione singola. Nessun duplicato
  nella barra del diff. Ogni file si
  collassa/espande con il suo chevron e con l'occhio Viewed.
- **Occhio "Viewed"** disegnato in GPU: occhio aperto (contorno a
  mandorla, iride, pupilla con riflesso, colore accent) per i file
  visti, occhio chiuso (palpebra curva con ciglia e piega, muted)
  per quelli non visti, in sidebar Tree/Flat e nell'header del file;
  click per alternare. Marca i file visti, li collassa
  e de-enfatizza, mostra il progresso `n/m files viewed`; l'opzione
  per nasconderli è in Settings → Diff (**Hide viewed files**). Lo stato è persistente (file locale sul desktop,
  `localStorage` sul web).
- **Commit**: tab con hash breve, autore, data e oggetto dei commit tra
  base e head, come in Azure DevOps. **Click su un commit** (hash o
  oggetto) carica il diff di quel singolo commit (genitore → commit,
  root incluso) nella vista Diff: Local via `git diff genitore commit`
  (`git show` per il root), GitHub via `GET /repos/:owner/:repo/commits/:sha`
  con `Accept: application/vnd.github.diff`, GitLab via
  `repository/commits/:sha/diff`, Azure via `diffs/commits` con
  `versionType=commit` (root: `commits/:id/changes`), sample con il
  sottoinsieme di file di quel commit. In vista commit i pannelli
  side-by-side mostrano hash genitore/commit al loro interno, lo Swap
  non è mostrato, e il pulsante **All changes** (icona freccia indietro
  + tooltip, sopra i pannelli e nella tab Commits) torna al confronto
  completo tra branch. Prev/Next per hunk, File diff mode (Options > File diff mode) e
  ricerca funzionano come nel confronto completo.
- **Immagini** PNG/JPEG/GIF/WebP/BMP cambiate: before/after
  side-by-side, slider, toggle; gestite aggiunte/cancellazioni.
  I byte arrivano da `git show ref:path` (locale), contents API raw
  (GitHub), files raw (GitLab) o items (Azure) e sono decodificati con
  il crate `image` e caricati come texture GPU. Se la sorgente non ha i
  byte (es. diff da file `.patch` trascinato) viene mostrato un placeholder esplicito.
- **Markdown**: per i file `.md` cambiati, toggle Diff/Preview con
  anteprima renderizzata (renderer leggero proprio: titoli, grassetto/
  corsivo/codice, liste, citazioni, blocchi di codice, link come testo).
  La preview ricostruisce il contenuto head dagli hunk (contesto + righe
  aggiunte); la ricostruzione è etichettata nel tooltip del pulsante,
  senza testi di aiuto visibili nell'interfaccia.
- **Syntax highlighting** leggero (tokenizer proprio): Rust,
  TypeScript/JavaScript, Python e fallback generico (JSON/TOML/Markdown…),
  colori GitHub in entrambi i temi, composto con gli sfondi +/-.
- **Word-level diff**: nelle righe accoppiate sono evidenziate solo le
  parole cambiate, con sfondo più forte.
- **Selezione testo**: modello di selezione proprio sulle righe del
  diff (niente label egui): trascina per selezionare tra righe, hunk
  e file, in vista unificata e side-by-side, in All files e Single
  file, nel confronto tra branch e nel diff di un singolo commit
  (anche nel whole-file). In side-by-side, finché il drag resta in un
  pannello viene selezionato e copiato solo quel lato; se attraversa
  il divisore la selezione diventa lineare tra i due pannelli e la
  copia segue l'ordine visivo (cella base, poi cella head, riga per
  riga). Attraversando un hunk o un file, la copia include
  l'intestazione `@@ … @@` o il percorso del file come riga propria.
  Doppio click seleziona la parola, triplo click la riga, Shift+click
  estende la selezione, Ctrl/Cmd+C copia, Esc o click su
  un'intestazione hunk la cancella, tasto destro apre il menu
  "Copy selection" / "Copy line" (icona + tooltip). Tenendo il drag
  vicino al bordo della lista virtualizzata lo scroll avanza da solo.
  Le altre occorrenze del testo selezionato (selezione su una sola
  riga) vengono evidenziate nel diff visibile. La selezione è
  memorizzata come intervallo riga/colonna: evidenziare una riga
  visibile costa O(1) e il testo viene estratto solo a fine drag o
  alla copia, quindi virtualizzazione e diff enormi restano fluidi.
- **Ignora whitespace**: uniforme per tutti i provider, con la stessa
  semantica di `git diff -w` (locale: `-w` a git; GitHub/GitLab/Azure:
  rigenerazione dai contenuti con confronto che ignora tutti gli
  spazi, crate `similar`). Le modifiche solo-whitespace spariscono,
  i file con sole modifiche whitespace sono nascosti (come con
  `git -w`; rinomine/aggiunte/cancellazioni restano, senza hunk
  testuali), le statistiche +/- sono ricalcolate sul diff mostrato
  e le righe vuote aggiunte restano visibili (come con `git -w`).
  Vale anche in vista singolo commit, CLI `--ignore-whitespace`/`-w`
  e MCP `ignore_whitespace`. Per sample/patch il filtro si applica
  agli hunk presenti nel patch.
- **Contesto / whole file**: contesto 3/10/25 righe uniforme per
  Local/GitHub/GitLab/Azure, anche in vista singolo commit: le API
  compare hanno contesto fisso, quindi per GitHub/GitLab i contenuti
  base (al merge-base, o al genitore in vista commit) e head vengono
  scaricati una volta sola, messi in cache per il confronto corrente
  e il diff è rigenerato in locale con `similar` al contesto scelto;
  i toggle successivi riusano la cache senza nuovi fetch (fetch con
  concorrenza limitata). Azure riusa i contenuti già scaricati.
  Whole file uniforme: intero file head (base per i cancellati, al
  merge-base/genitore) da Local/GitHub/GitLab/Azure, riusando la
  cache contenuti quando presente; per sample/patch è ricostruito
  dagli hunk ed etichettato solo nel tooltip del pulsante. Per
  sample/patch il contesto non può superare quello presente nel
  patch (può solo ridursi).
- **Ricerca nel diff**: conteggio match, highlight, Prev/Next match
  con salto al match. Ctrl+F mette a fuoco la ricerca in entrambe le
  modalità: con **Show all files diff** cerca in tutti i file
  mostrati (highlight e salto attraversano i file, restando in
  quella modalità), con **Show single file diff** cerca solo nel
  file mostrato.
- **Diff enormi / performance**: lista righe di testo virtualizzata
  (`show_viewport` + offset in cache + ricerca binaria del viewport) e
  lista file virtualizzata (`show_rows`): vengono disegnate solo le
  righe visibili, anche con 10.000 file o file da 50.000 righe
  cambiate (test di stress nel repo). Statistiche +/-, ricerca e
  filtro file sono in cache e non vengono ricalcolati a ogni frame;
  coppie side-by-side e controparti word-diff sono risolte una volta
  sola quando la lista righe viene costruita. Contesto/whitespace:
  il confronto di default (3 righe, whitespace visibile) non scarica
  contenuti aggiuntivi; la rigenerazione avviene solo al cambio di
  impostazioni o all'arrivo dei contenuti, mai a ogni frame. Le viste speciali
  (immagini/preview/whole-file) valgono per pochi file alla volta:
  con migliaia di file visibili resta attiva la lista virtualizzata.
- **Icone e tooltip**: ogni pulsante e menu ha un'icona disegnata
  in GPU (stile Octicons) e un tooltip che spiega cosa fa; i
  dropdown sono un unico componente generale (valore a sinistra,
  chevron curato in segmento a destra con divisore, opzioni solo
  testo con attiva evidenziata ed eventuale spunta)
  usato per provider e Settings → Diff, con
  lo stesso segmento+chevron sul pulsante dei suggerimenti branch
  (eccezione: la dialog Settings è solo testo, a parte le icone
  sole/luna/monitor del tema e il chevron dei dropdown);
  nell'interfaccia non ci sono testi di aiuto, solo etichette
  funzionali. I nomi dei branch non sono ripetuti sopra i pannelli né
  in toolbar: in side-by-side ogni pannello mostra il proprio branch
  dentro la sua intestazione (icona branch + nome, Swap centrato tra
  i pannelli nella striscia sopra, con Prev a sinistra e Next a
  destra); in vista unificata li mostrano solo i campi di input.
- **Apri in VS Code**: desktop locale `code -g path:line`; GitHub apre
  il link `github.dev` del file; GitLab apre il **Web IDE** GitLab
  (editor basato su VS Code sull'istanza, anche self-hosted:
  `/-/ide/project/<progetto>/edit/<branch>/-/<path>`; GitLab non ha
  una route `vscode.dev`, e in vista singolo commit il link va alla
  vista file GitLab a quel commit); Azure DevOps apre VS Code for
  the Web con la forma documentata `vscode.dev/dev.azure.com/<org>/
  <project>/_git/<repo>?path=/<path>&version=GB<branch>` (`GC<commit>`
  in vista commit; `vscode.dev/azure` è Cloud Shell, non Azure
  Repos). Etichetta e tooltip del pulsante nominano la destinazione
  effettiva. File cancellati si aprono dal lato base.
- **Scorciatoie**: Ctrl+, Settings, `j`/`k`/frecce diff (hunk)
  successivo/precedente poi file, `u` vista unificata, `s`
  side-by-side, `T` tema, Ctrl+F ricerca, Invio in un campo provider
  = Compare (nei suggerimenti branch seleziona), Ctrl+Invio Compare
  da ovunque, Su/Giù nei suggerimenti branch, Invio nella ricerca =
  match successivo, Ctrl/Cmd+C copia la selezione, Esc la cancella /
  chiude Settings o i suggerimenti (elenco completo in Settings →
  Shortcuts). I pulsanti disegnati hanno anello di focus da tastiera
  visibile e le scorciatoie a lettera funzionano anche quando un
  pulsante ha il focus (solo i campi di testo le bloccano).

## Chiamarlo da Claude Code, Codex, Antigravity, Orca

Questi strumenti supportano **server MCP** e **comandi shell**: non esiste
un plugin nativo per nessuno di loro, ma entrambi i canali funzionano.

### CLI

```sh
# Apri la GUI con un confronto già caricato
diffosaur compare --repo ~/code/app --base main --head feature/login
diffosaur compare --provider github --repo owner/repo --base main --head feature
diffosaur compare --provider gitlab --instance https://gitlab.com --repo group/project --base main --head feature
diffosaur compare --provider azure --org ORG --project P --repo R --base main --head feature
diffosaur --patch change.patch --theme light --view split
diffosaur compare --provider github --repo owner/repo --base main --head feature --context 25 --ignore-whitespace

# Headless: JSON su stdout, nessuna GUI (per script e AI tool)
diffosaur compare --repo . --base main --head HEAD --summary
diffosaur compare --provider gitlab --repo group/project --base main --head feature --context 10 -w --summary
diffosaur --help
```

### Server MCP (stdio)

```sh
diffosaur mcp
```

Tool esposti: `compare_branches` (provider/repo/base/head → riepilogo
JSON, con `open_gui: true` apre anche la GUI) e `open_diff`
(`patch_text` o `patch_file` → apre la GUI e restituisce il riepilogo).
Entrambi accettano `context_lines` (3/10/25) e `ignore_whitespace`,
applicati allo stesso modo in riepilogo e GUI; il JSON riporta
`context_lines`/`ignore_whitespace` e conteggi ricalcolati.

Configurazione generica in formato `mcpServers` (adatta il percorso del
binario; ogni strumento ha il suo file di config — es. `.mcp.json` per
Claude Code, `~/.codex/config.toml` per Codex in formato TOML equivalente,
le impostazioni MCP di Antigravity/Orca):

```json
{
  "mcpServers": {
    "diffosaur": {
      "command": "/percorso/assoluto/diffosaur",
      "args": ["mcp"]
    }
  }
}
```

Esempio TOML (Codex):

```toml
[mcp_servers.diffosaur]
command = "/percorso/assoluto/diffosaur"
args = ["mcp"]
```

## Limiti noti della v1

- **Azure DevOps** non verificato end-to-end senza org/PAT reali;
  parsing, generazione diff, URL ed errori sono coperti da test con
  fixture sulle forme documentate REST 7.1. Nel `--summary` headless
  Azure riporta conteggi +/- scaricando i contenuti di ogni file
  cambiato (fetch sequenziali: più lento su diff grandi; se Azure
  tronca la lista cambiamenti il JSON include `"truncated": true`).
- **Selezione testo**: copre le righe di testo del diff e del
  whole-file, anche tra pannelli side-by-side; restano fuori
  l'anteprima Markdown renderizzata e le immagini (un file in
  preview/immagine attraversato dal drag contribuisce solo con il
  suo percorso nella copia). L'autoscroll durante il drag vale per
  la lista virtualizzata principale; nei corpi speciali (whole-file,
  preview) si può usare la rotella durante il drag. Cambiare vista
  (unificata/side-by-side), diff, file visibili o stato
  whole-file/preview/collasso di un file selezionato cancella la
  selezione, perché le posizioni riga/colonna non sarebbero più
  valide. Verificata con test unitari su intervalli, estrazione e
  parola; interazione mouse non verificata visivamente in ambiente
  headless.
- **Virtualizzazione**: riguarda le righe di diff testuale; corpi
  speciali (immagini, preview Markdown, whole-file) sono renderizzati
  normalmente. Le righe lunghe non vanno a capo (scroll orizzontale).
- **Markdown preview**: ricostruita dagli hunk, non dal file completo;
  niente tabelle/immagini/HTML nel renderer leggero.
- **Syntax highlighting**: per riga; commenti a blocco multi-riga e
  template literal sono approssimati.
- **Contesto/whitespace remoti**: per GitHub/GitLab richiedono lo
  scaricamento dei contenuti base/head dei file cambiati (una volta,
  in cache per il confronto; lato base al merge-base). Se il
  merge-base o i contenuti di alcuni file non sono scaricabili, quei
  file restano sul diff del provider (whitespace filtrato dagli
  hunk, contesto come inviato) con avviso nella status bar / nel
  JSON (`contents_failed`/`note`). File molto grandi o submodule
  possono fallire il fetch contenuti e ricadere in questo caso.
  Per sample/patch il contesto è limitato a quello nel patch.
  Implementato sulle forme documentate delle API e coperto da test
  unitari (rigenerazione, contesto, whitespace, URL, parsing
  merge-base); non verificato end-to-end con repo GitHub/GitLab
  reali in ambiente headless.
- **Diff per-commit Azure**: implementato sulle forme documentate
  dell'API 7.1 (`diffs/commits`/`commits/:id/changes`, contenuti con
  `versionType=commit`), non ancora verificato end-to-end con
  org/PAT reali, come il resto del provider Azure.
- **GitLab self-hosted nel browser**: l'istanza deve permettere CORS
  verso l'origine della pagina.
- **VS Code**: locale desktop, `github.dev` per GitHub, Web IDE
  GitLab per GitLab (vista file in vista singolo commit) e link
  `vscode.dev` per Azure DevOps; costruzione URL coperta da test
  unitari, apertura live non verificata in ambiente headless.

## Prossimi passi

Syntax highlighting più ricco (tree-sitter), commenti inline stile
review, virtualizzazione anche per le
viste speciali, verifica Azure end-to-end, build web pubblicata con
deep link pronti da condividere.

## Test

```sh
cargo test                 # parser diff, selezione, markdown, syntax, provider, CLI, MCP
cargo check                # desktop
cargo check --target wasm32-unknown-unknown
```
