# Every installed package with the file that asks for it, for change.rs.
nixos: let
  list = scope: definitions: builtins.concatMap (definition: map (package: {
    inherit scope;
    file = toString definition.file;
    path = builtins.unsafeDiscardStringContext package.outPath;
    name = package.pname or package.name;
  }) (builtins.filter (package: package ? outPath) definition.value)) definitions;
in {
  system = nixos.config.system.build.toplevel.outPath;
  # The apps of added-apps, by the package that is installed for each.
  apps = builtins.mapAttrs (_: app: if app.install then builtins.unsafeDiscardStringContext app.installed.outPath else null)
    (nixos.config.system.build.addedApps or { });
  packages = list "system" nixos.options.environment.systemPackages.definitionsWithLocations
    ++ builtins.concatMap (definition: builtins.concatLists (builtins.attrValues (builtins.mapAttrs (user: value:
      if value ? packages then list user [ { inherit (definition) file; value = value.packages; } ] else [ ]) definition.value)))
      nixos.options.users.users.definitionsWithLocations;
}
