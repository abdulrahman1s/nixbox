{ runCommand, src, version }: runCommand "hello-source-${version}" { pname = "hello-source"; passthru = { inherit src; }; } "touch $out"
