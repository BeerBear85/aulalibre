# Aula-overblik (5 skoledage per barn)

`aula overview` bygger én HTML-side med de næste skoledage for hvert barn:

- **Kalender**: ture, arrangementer, lektioner (per dag)
- **Skolemad**: bestilte retter fra "Skolemad"-widgeten (Pay4it)
- **Ugeplan/lektier**: ugeplan fra "Ugeplan forældre" (Meebook, widget 0004)
- **Beskeder** og **opslag (Overblik)** fra de seneste dage, med fremhævning af nøgleord som "tur" og "udflugt"

## Kom i gang (Windows/PC)

1. Installér Rust: <https://rustup.rs> (stable-msvc).
2. Installér Visual Studio Build Tools med C++ (kræves til linkeren og C-afhængigheder som `ring`):
   ```
   winget install Microsoft.VisualStudio.2022.BuildTools --override "--quiet --wait --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended"
   ```
3. Byg kun CLI'et (FUSE-delen bygger ikke på Windows). Programmet hedder `aula-cli.exe`:
   ```
   cd aula
   cargo build --release -p aula-cli
   ```
4. Log ind med MitID (åbner browseren):
   ```
   target\release\aula-cli auth login --manual --level 3
   ```
   Efter login lander browseren på en side, der ikke indlæses, eller på Aulas
   "Fortsæt login"-side. Kopiér hele adressen fra adresselinjen og indsæt den i
   terminalen. Både `https://app-private.aula.dk/?code=...` og
   `https://app-redirect.aula.dk/?returnUri=...` virker direkte; du behøver ikke
   trykke "Fortsæt login". Login gælder ca. en time.
5. Kopiér `overview.example.yaml` til `overview.yaml` og ret navne m.m.
   `overview.yaml` og `overblik*.html` er i `.gitignore`.
6. Find de rigtige widget-ID'er:
   ```
   target\release\aula-cli overview --config ..\overview.yaml --list-widgets
   ```
7. Byg overblikket:
   ```
   target\release\aula-cli overview --config ..\overview.yaml --out ..\overblik.html
   ```

## Se et eksempel uden login

```
aula-cli.exe overview --demo --out ..\demo.html
```

Laver siden med opdigtede data, så du kan se layoutet.

## Planlægning

Brug Windows Opgaveplanlægning til at køre kommandoen fra trin 7 hver morgen.
Læg `--out` i en OneDrive/Google Drive-mappe, så kan siden åbnes på telefonen.
Når login er udløbet, skriver kommandoen det, og du kører trin 4 igen.

## Kendte begrænsninger

- Ugeplan- og Skolemad-API'erne er tredjeparts og ikke officielt dokumenteret.
  Meebook (ugeplan) og Pay4it (skolemad) er testet mod et rigtigt login.
  Min Uddannelse-varianten af ugeplanen er ikke. Fejler en kilde, vises en
  advarsel øverst på siden, og resten virker stadig.
- Skolemad viser kun det, der er **bestilt**, ikke skolens generelle menu.
- Opslag vises under "Fælles", fordi de typisk er delt med en klasse.
- Aula udfaser gamle API-versioner (svarer HTTP 410 Gone). CLI'et bruger v25.
