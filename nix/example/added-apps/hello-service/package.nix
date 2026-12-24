{ runCommand, pin }: runCommand "hello-service-${pin.version}" { pname = "hello-service"; } "echo ${pin.sha256} > $out"
