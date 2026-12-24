{ runCommand, src, version }: runCommand "hello-editor-${version}" { pname = "hello-editor"; passthru = { inherit src; }; } "touch $out"
