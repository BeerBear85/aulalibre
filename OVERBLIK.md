# Aula-overblik (5 skoledage per barn)

`aula overview` bygger én HTML-side med de næste skoledage for hvert barn:

- **Kalender**: ture, arrangementer, lektioner (per dag)
- **Skolemad**: bestilte retter fra "Skolemad"-widgeten (Pay4it)
- **Ugeplan/lektier**: ugebrev fra "Ugeplan forældre" (Min Uddannelse)
- **Beskeder** og **opslag (Overblik)** fra de seneste dage, med fremhævning af nøgleord som "tur" og "udflugt"

## Kom i gang (Windows/PC)

1. Installér Rust: <https://rustup.rs>
2. Byg kun CLI'et (FUSE-delen bygger ikke på Windows):
   ```
   cd aula
   cargo build --release -p aula-cli
   ```
3. Log ind med MitID (åbner browseren, indsæt redirect-URL'en bagefter):
   ```
   target\release\aula auth login --manual
   ```
4. Kopiér `overview.example.yaml` til `overview.yaml` og ret navne m.m.
   `overview.yaml` og `overblik*.html` er i `.gitignore`.
5. Find de rigtige widget-ID'er:
   ```
   target\release\aula overview --config ..\overview.yaml --list-widgets
   ```
6. Byg overblikket:
   ```
   target\release\aula overview --config ..\overview.yaml --out ..\overblik.html
   ```

## Planlægning

Brug Windows Opgaveplanlægning til at køre kommandoen fra trin 6 hver morgen.
Læg `--out` i en OneDrive/Google Drive-mappe, så kan siden åbnes på telefonen.
Når login er udløbet, skriver kommandoen det, og du kører trin 3 igen.

## Kendte begrænsninger

- Ugeplan- og Skolemad-API'erne er tredjeparts og ikke officielt dokumenteret. De er
  bygget efter offentligt kendt adfærd og er **ikke testet mod et rigtigt login endnu**.
  Fejler en kilde, vises en advarsel øverst på siden, og resten virker stadig.
- Skolemad viser kun det, der er **bestilt**, ikke skolens generelle menu.
- Opslag vises under "Fælles", fordi de typisk er delt med en klasse.
