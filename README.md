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
https://tuo-host/diffosaur/?provider=github&repo=owner/repo&base=main&head=feature&theme=dark&view=split
```

Parametri: `provider` (`github|gitlab|azure`), `repo`, `base`, `head`,
`instance` (GitLab), `org`/`project` (Azure), `theme` (`dark|light`),
`view` (`unified|split`).

## Confrontare due branch

Dropdown provider in alto a destra (icona + nome): **Local / GitHub / GitLab / Azure DevOps**. I campi sotto hanno solo icona, placeholder e tooltip (niente etichette "Repo:"/"Base:"/"Head:"). Il pulsante **Swap** (icona ⇄ tra i campi base e head, attivo solo
quando entrambi i branch sono presenti; in vista side-by-side sta al
centro, tra i due pannelli) scambia base e head e ri-esegue il
confronto (non è mostrato per diff di esempio o da file `.patch` trascinato, che non hanno branch).

- **Local** (desktop): percorso del repo + ref base/head. Esegue
  `git diff base...head` (three-dot, come GitHub). I ref possono essere
  branch locali o remote-tracking, es. `main` vs `origin/feature`:
  è così che si confronta locale vs remoto. Con "git fetch first"
  aggiorna prima i ref remoti. I commit sono `git log base..head`.
- **GitHub**: `owner/repo` + branch base/head, via compare API
  (`Accept: application/vnd.github.diff` per il diff, JSON per i commit).
- **GitLab**: URL istanza (default `https://gitlab.com`, quindi anche
  self-hosted) + progetto `group/project` + base/head, via
  `GET /api/v4/projects/:id/repository/compare?from=…&to=…`.
- **Azure DevOps**: organization, project, repository, base/head.
  Usa la REST API 7.1 (`diffs/commits` per i file cambiati, `commits`
  per la lista commit) e genera il diff unificato localmente dai
  contenuti base/target (crate `similar`). **Nota:** implementato sulle
  forme documentate dell'API e testato con fixture JSON, ma non ancora
  verificato end-to-end con un'organizzazione/PAT reali.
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

Errori 401/403/404 mostrano messaggi distinti (token errato vs permessi
vs repo/branch non trovato; i repo privati senza token valido danno 404).
Per il `--summary` headless su repo privati, imposta la variabile
d'ambiente `DIFFOSAUR_TOKEN`.

## Funzioni principali

- **Stile GitHub (Primer)**: palette chiara/scura con colori canvas,
  bordo, accento blu, verde/rosso diff e highlight di parola più forte;
  pulsanti arrotondati 6px, header file su barra subtle con chevron di
  collasso, statistiche +/-, occhio Viewed e menu "..." (copia path,
  apri in VS Code, whole file, mark viewed). È un viewer: niente
  funzioni social GitHub (approve/review/merge).
- **Barra superiore organizzata** come GitHub "Files changed": titolo,
  tab Diff/Commits e navigazione file a sinistra; icona tema e
  **dropdown provider** (Local/GitHub/GitLab/Azure DevOps, ognuno con
  icona e tooltip) allineati a destra; sotto, i campi del provider
  scelto, poi barra
  impostazioni diff con riepilogo "N changed files with +X additions
  and -Y deletions", dropdown Unified/Side-by-side, menu **Diff
  settings** (hide whitespace, righe di contesto, vista), **Expand
  all / Collapse all** e ricerca nel diff.
- **Tooltip ovunque**: ogni pulsante/controllo spiega cosa fa al passaggio
  del mouse, con scorciatoia da tastiera quando esiste; i controlli
  disabilitati (es. Swap senza entrambi i branch) spiegano perché.
- **Pannelli ridimensionabili**: trascina il divisore tra i pannelli
  side-by-side (20%-80%, doppio click per 50/50; lo Swap resta centrato
  sul divisore, con margine ai lati) e il bordo della lista
  file; la lista file si può anche collassare/espandere con « / ».
  Rapporto split, larghezza e stato collassato della sidebar sono
  persistenti (file locale / localStorage; mai token).
- **Vista unificata / side-by-side** da un dropdown in toolbar
  (scorciatoie `u`/`s`); numeri di
  riga vecchi/nuovi, righe verdi/rosse stile GitHub. In side-by-side i
  pannelli occupano la larghezza visibile e le righe lunghe vengono
  tagliate dentro il proprio pannello.
- **Tema chiaro/scuro** con pulsante icona sole/luna in toolbar
  (scorciatoia `t`).
- **Lista file** con `+aggiunte/-rimozioni`, filtro per percorso,
  campo **Jump to file**, click per un singolo file o tutti. Pulsanti
  **Prev** (a sinistra) e **Next** (a destra) sopra i pannelli: ogni
  pressione salta al diff (hunk) successivo/precedente nel file,
  scorrendo la vista, e finiti gli hunk passa al file
  successivo/precedente (frecce, `j`/`k`); hunk corrente evidenziato.
- **Selezione file**: il dropdown con icona **All files / Single file**
  accanto alla barra di ricerca sceglie la modalità: **All files** mostra
  tutti i file insieme nello stesso diff e disabilita la ricerca (campo
  grigio, tooltip esplicativo); **Single file** mostra un solo file e
  riabilita la ricerca. Cliccare un file nella lista passa
  automaticamente a Single file. Nessun duplicato nella sidebar.
- **Occhio "Viewed"** disegnato in GPU: marca i file visti, li collassa
  e de-enfatizza, mostra il progresso `n/m files viewed`, opzione per
  nasconderli. Lo stato è persistente (file locale sul desktop,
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
  completo tra branch. Prev/Next per hunk, dropdown All files/Single
  file e ricerca funzionano come nel confronto completo.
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
  aggiunte) ed è etichettata come tale.
- **Syntax highlighting** leggero (tokenizer proprio): Rust,
  TypeScript/JavaScript, Python e fallback generico (JSON/TOML/Markdown…),
  colori GitHub in entrambi i temi, composto con gli sfondi +/-.
- **Word-level diff**: nelle righe accoppiate sono evidenziate solo le
  parole cambiate, con sfondo più forte.
- **Selezione testo**: trascina per selezionare (anche tra righe),
  doppio click per la parola, Ctrl/Cmd+C per copiare, tasto destro per
  il menu "Copy line". Le altre occorrenze del testo selezionato
  vengono evidenziate nel diff visibile.
- **Ignora whitespace**: in locale passa `-w` a git; con gli altri
  provider nasconde le coppie di righe che differiscono solo per spazi.
- **Contesto / whole file**: contesto 3/10/25 righe (git locale e
  generazione Azure; le API compare di GitHub/GitLab hanno contesto
  fisso) e vista dell'intero file head per il file selezionato.
- **Ricerca nel diff**: conteggio match, highlight, Prev/Next match
  con salto al file giusto. Ctrl+F mette a fuoco la ricerca. La ricerca
  è disabilitata in modalità All files (dropdown accanto alla barra di
  ricerca): passa a Single file per cercare.
- **Diff enormi / performance**: lista righe di testo virtualizzata
  (`show_viewport` + offset in cache + ricerca binaria del viewport) e
  lista file virtualizzata (`show_rows`): vengono disegnate solo le
  righe visibili, anche con 10.000 file o file da 50.000 righe
  cambiate (test di stress nel repo). Statistiche +/-, ricerca e
  filtro file sono in cache e non vengono ricalcolati a ogni frame;
  coppie side-by-side e controparti word-diff sono risolte una volta
  sola quando la lista righe viene costruita. Le viste speciali
  (immagini/preview/whole-file) valgono per pochi file alla volta:
  con migliaia di file visibili resta attiva la lista virtualizzata.
- **Icone e tooltip**: ogni pulsante, dropdown e menu ha un'icona
  disegnata in GPU (stile Octicons) e un tooltip che spiega cosa fa;
  nell'interfaccia non ci sono testi di aiuto, solo etichette
  funzionali. I nomi dei branch non sono ripetuti sopra i pannelli né
  in toolbar: in side-by-side ogni pannello mostra il proprio branch
  dentro la sua intestazione (icona branch + nome, Swap centrato tra
  i pannelli nella striscia sopra, con Prev a sinistra e Next a
  destra); in vista unificata li mostrano solo i campi di input.
- **Apri in VS Code**: desktop locale `code -g path:line`; GitHub apre
  il link `github.dev` corrispondente.
- **Scorciatoie**: `j`/`k`/frecce diff (hunk) successivo/precedente, poi file, `u` vista
  unificata, `s` side-by-side, `t` tema, Ctrl+F ricerca.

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

# Headless: JSON su stdout, nessuna GUI (per script e AI tool)
diffosaur compare --repo . --base main --head HEAD --summary
diffosaur --help
```

### Server MCP (stdio)

```sh
diffosaur mcp
```

Tool esposti: `compare_branches` (provider/repo/base/head → riepilogo
JSON, con `open_gui: true` apre anche la GUI) e `open_diff`
(`patch_text` o `patch_file` → apre la GUI e restituisce il riepilogo).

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
  parsing e generazione diff sono coperti da test con fixture.
  Nel `--summary` headless Azure non riporta conteggi +/- (servirebbero
  i contenuti di ogni file; la GUI li calcola).
- **Selezione testo**: egui seleziona tra label adiacenti (drag
  multi-riga, doppio click, Ctrl+C funzionano), ma la selezione non
  attraversa pannelli/aree di scroll diverse e il menu contestuale
  copia l'intera riga come fallback documentato.
- **Virtualizzazione**: riguarda le righe di diff testuale; corpi
  speciali (immagini, preview Markdown, whole-file) sono renderizzati
  normalmente. Le righe lunghe non vanno a capo (scroll orizzontale).
- **Markdown preview**: ricostruita dagli hunk, non dal file completo;
  niente tabelle/immagini/HTML nel renderer leggero.
- **Syntax highlighting**: per riga; commenti a blocco multi-riga e
  template literal sono approssimati.
- **Contesto espanso**: solo git locale (e generazione Azure); le API
  compare di GitHub/GitLab restituiscono contesto fisso.
- **Diff per-commit Azure**: implementato sulle forme documentate
  dell'API 7.1 (`diffs/commits`/`commits/:id/changes`, contenuti con
  `versionType=commit`), non ancora verificato end-to-end con
  org/PAT reali, come il resto del provider Azure.
- **GitLab self-hosted nel browser**: l'istanza deve permettere CORS
  verso l'origine della pagina.
- **VS Code**: solo locale desktop e link github.dev per GitHub.

## Prossimi passi

Syntax highlighting più ricco (tree-sitter), commenti inline stile
review, virtualizzazione anche per le
viste speciali, verifica Azure end-to-end, build web pubblicata con
deep link pronti da condividere.

## Test

```sh
cargo test                 # parser diff, markdown, syntax, provider, CLI, MCP
cargo check                # desktop
cargo check --target wasm32-unknown-unknown
```
