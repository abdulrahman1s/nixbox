# Only the pin refresher, for CI: Python's standard library, no GTK.
{ writeShellApplication, python3, git, nix }:

writeShellApplication {
  name = "app-updates-pin";
  runtimeInputs = [ python3 git nix ];
  text = ''
    PYTHONDONTWRITEBYTECODE=1 PYTHONPATH=${../.} exec python3 -m app_updates.pin "$@"
  '';
}
