# Questions

Open the Questions view (Inbox) from the Mods view. The mod is native, so it is always installed and carries no Turn off or Uninstall.

## Maintainers: re-shoot the preview

The preview shows the demo world, which holds invented rows only. Re-shoot it with a branch-built fno:

```
fno mux app shot --theme dark --mode inbox --out plugins/fno-panels/mods/questions/preview.png
sips --cropToHeightWidth 550 1912 --cropOffset 90 648 plugins/fno-panels/mods/questions/preview.png
```
