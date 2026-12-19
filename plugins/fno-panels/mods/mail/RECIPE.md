# Mail

Open the Mail panel from the Mods view. The mod is native, so it is always installed and carries no Turn off or Uninstall.

## Maintainers: re-shoot the preview

The preview shows the demo world, which holds invented rows only. Re-shoot it with a branch-built fno:

```
fno mux app shot --theme dark --mode chat --ui mail --out plugins/fno-panels/mods/mail/preview.png
sips --cropToHeightWidth 290 638 --cropOffset 165 1922 plugins/fno-panels/mods/mail/preview.png
```
