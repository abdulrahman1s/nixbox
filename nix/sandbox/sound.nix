{ runCommandCC, rustc }:

runCommandCC "sandbox-sound"
{
  strictDeps = true;
  nativeBuildInputs = [ rustc ];
  meta.mainProgram = "sandbox-sound";
} ''
  mkdir -p $out/bin
  rustc --edition 2024 -O -D warnings -o $out/bin/sandbox-sound ${./sound.rs}
''
