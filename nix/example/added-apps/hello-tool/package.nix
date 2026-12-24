{ hello, src, version }: hello.overrideAttrs { pname = "hello-tool"; inherit version; }
