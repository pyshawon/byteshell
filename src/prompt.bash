# Written by byteshell, which starts bash with this file so it can shorten the prompt.
# Your own bash files are not changed, and are read as usual.
# The app knows by this mark that a message is from here, and not from something you run.
_byteshell_mark=${BYTESHELL_MARK-}
unset BYTESHELL_MARK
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

# Yours come last: bash would also use them in what it still has to read here.
_byteshell_alias() {
  local each
  while IFS= read -r each; do
    [ -z "$each" ] || alias -- "$each"
  done <<< "${BYTESHELL_ALIASES-}"
  unset BYTESHELL_ALIASES
  unset -f _byteshell_alias
}
# You may want to keep your own prompt.
if [ -z "${BYTESHELL_PROMPT-}" ]; then
  _byteshell_alias
  return 0
fi

# The first command keeps the status before your own commands can change it, and the last one
# sets the prompt after them. Red if the last command failed.
_byteshell_status() {
  _byteshell_color=$(($? ? 31 : 34))
  return $((_byteshell_color == 31))
}
# As a title of the window, with another sign for ";", which would divide it.
_byteshell_tell() {
  [[ $1 == *[[:cntrl:]]* ]] || printf '\e]2;%s\a' "$_byteshell_mark${1//;/}"
}
_byteshell_prompt() {
  # For the suggestions: what you ran, if bash has put it in the history.
  local last=$(HISTTIMEFORMAT= builtin history 1)
  if [ -z "${_byteshell_last-}" ]; then
    _byteshell_tell "bash ${HISTFILE-}"
  elif [ "$last" != "$_byteshell_last" ] && [ -n "${HISTFILE-}" ] && [[ $last =~ ^\ *[0-9]+\*?\ \ ?(.*) ]]; then
    _byteshell_tell "ran ${BASH_REMATCH[1]}"
  fi
  _byteshell_last=${last:-none}
  _byteshell_tell prompt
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
_byteshell_alias
