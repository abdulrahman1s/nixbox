# Only the pin refresher, for CI: Python's standard library, no GTK.
{ writeShellApplication, python3, git, nix }:

writeShellApplication {
  name = "nixbox-pin";
  runtimeInputs = [ python3 git nix ];
  text = ''
    PYTHONDONTWRITEBYTECODE=1 PYTHONPATH=${../.} exec python3 -m nixbox.pin "$@"
  '';
}
