{ runCommand, src, version }: runCommand "hello-commit-${version}" { pname = "hello-commit"; passthru = { inherit src; }; } "touch $out"
