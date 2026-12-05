# Design lab

Renders a static mock of the main window with the real theme files
(`src/GitWorktreeClient.Desktop/Theme/*.axaml`) through Avalonia's headless Skia backend,
in light and dark, for the Changes view, the History view and an open selector flyout.
It needs no display and no repository.

```
dotnet run --project design/lab -c Release -- design/lab/shots
```

`MainMock.axaml` is the reference for layout, spacing and which style classes each element uses.
Change the theme, rerun, and compare the PNGs before touching the app.
