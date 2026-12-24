{ runCommand, src, version }: runCommand "hello-page-${version}" { pname = "hello-page"; passthru = { inherit src; }; } "touch $out"
