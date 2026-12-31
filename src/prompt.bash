# Written by byteshell, which starts bash with this file so it can shorten the prompt.
# Your own bash files are not changed, and are read as usual.
if [ -n "$BYTESHELL_LOGIN" ]; then
  # What a login shell reads.
  [ -r /etc/profile ] && . /etc/profile
  for _byteshell_file in ~/.bash_profile ~/.bash_login ~/.profile; do
    if [ -r "$_byteshell_file" ]; then
      . "$_byteshell_file"
      break
    fi
  done
  unset _byteshell_file
elif [ -r ~/.bashrc ]; then
  . ~/.bashrc
fi
unset BYTESHELL_LOGIN

# The first command keeps the status before your own commands can change it, and the last one
# sets the prompt after them. Red if the last command failed.
_byteshell_status() {
  _byteshell_color=$(($? ? 31 : 34))
  return $((_byteshell_color == 31))
}
_byteshell_prompt() {
  PS1='\[\e['$_byteshell_color'm\]${BYTESHELL_PROMPT}\[\e[0m\] '
}
PROMPT_COMMAND="_byteshell_status${PROMPT_COMMAND:+
$PROMPT_COMMAND}"
case $(declare -p PROMPT_COMMAND) in
  "declare -a"*) PROMPT_COMMAND+=(_byteshell_prompt) ;;
  *) PROMPT_COMMAND+=$'\n_byteshell_prompt' ;;
esac
# A bash started from this one does not know these functions.
export -n PROMPT_COMMAND
