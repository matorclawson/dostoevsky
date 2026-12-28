bump: patch
Ranked-only handles make their scratch directory when first needed, so opening one with a saved view draws no random bytes (about 20 ms saved at the first open of a process on macOS).
