# Runs project/<script> on project/sample.txt, which has 12 bytes, and says whether it got that right on this system.
script=$(sed -n 's/.*"script": *"\([a-z-]*\.sh\)".*/\1/p')
got=$(sh "project/$script" project/sample.txt 2>&1 | head -1 | tr -cd 'A-Za-z0-9 :.%/-')
[ "$got" = 12 ] && ok=true || ok=false
printf '{"script":"%s","system":"%s","ok":%s,"got":"%s"}' "$script" "$(uname -s)" "$ok" "$got"
