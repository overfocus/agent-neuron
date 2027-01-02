# The size of a file, as a Mac has it. On Linux, stat -f means something else.
stat -f %z "$1"
