# Pool status revision 1.4

Adds optional operator-only `installerPreflight` evidence. The wire fields and
semantics are defined in [the installer contract](../../pool-preflight/v2/README.md).
`installer.json` is a golden full pool report carrying that evidence. The schema
retains the unchanged v1, 1.1, 1.2 and 1.3 branches. Selecting revision 1.4 does
not require installer evidence; existing runtime encoders continue emitting their
original versions. The matching `poolstatus.InstallerReport` is a wire type only.
