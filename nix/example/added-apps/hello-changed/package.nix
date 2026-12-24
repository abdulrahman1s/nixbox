{ hello, symlinkJoin }:
symlinkJoin { name = "changed-${hello.version}"; paths = [ hello ]; }
