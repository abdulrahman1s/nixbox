{ hello, src, version }: hello.overrideAttrs { pname = "hello-window"; inherit version; }
