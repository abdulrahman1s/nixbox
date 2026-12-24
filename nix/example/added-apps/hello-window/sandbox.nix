{ presets, ... }:
{
  name = "hello";
  presets = [ "controller" ];
  persist.files = [ "/.hello-${toString (builtins.length presets)}" ];
}
