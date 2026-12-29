## What & why

<!-- Describe the change and the problem it solves. -->

## Checks

- [ ] `dotnet build AudioSync.sln -c Release` passes with no new warnings
- [ ] `dotnet test -c Release` passes
- [ ] CLI self-test passes: `dotnet run --project src/AudioSync.Cli -c Release -- demo --frames 120 --loss 0.03`
- [ ] Protocol change → `docs/PROTOCOL.md` updated + tests added
- [ ] No code copied from GPL/AGPL/proprietary projects (see `docs/PRIOR-ART.md`)
