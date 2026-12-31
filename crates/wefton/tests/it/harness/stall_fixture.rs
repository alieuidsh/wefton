pub const SCRIPT: &str = "exec 3<&0; trap 'wait \"$kid\"; sleep 0.2; : > \"$1\"; trap \"\" TERM; exec cat <&3' TERM; cat <&3 & kid=$!; wait \"$kid\"; sleep 1";
