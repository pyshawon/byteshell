# Written by byteshell, which starts zsh here so it can shorten the prompt.
# Your own zsh files are not changed, and are read as usual.
if [[ -n ${BYTESHELL_ZDOTDIR-} ]]; then
  export ZDOTDIR=$BYTESHELL_ZDOTDIR
else
  unset ZDOTDIR
fi
unset BYTESHELL_ZDOTDIR
# The app knows by this mark that a message is from here, and not from something you run.
typeset -g _byteshell_mark=${BYTESHELL_MARK-}
unset BYTESHELL_MARK
typeset -g _byteshell_aliases=${BYTESHELL_ALIASES-}
unset BYTESHELL_ALIASES

if [[ -o interactive && -n $_byteshell_aliases ]]; then
  # Once, before the first prompt, so that yours come after those in your files.
  _byteshell_alias() {
    emulate -L zsh
    local each
    for each in ${(f)_byteshell_aliases}; do
      alias -- $each
    done
    precmd_functions=(${precmd_functions:#_byteshell_alias})
  }
  typeset -ga precmd_functions
  precmd_functions+=(_byteshell_alias)
  # Your files may put their own list in the place of that one.
  zmodload zsh/sched 2>/dev/null && sched +0 _byteshell_alias
fi

if [[ -o interactive && -n ${BYTESHELL_PROMPT-} ]]; then
  _byteshell_prompt() {
    # Your own options may change how zsh reads the lines below.
    emulate -L zsh
    _byteshell_tell prompt
    # Red if the last command failed, but not for what your own files did before the first one.
    if (( ! $+_byteshell_failed )); then
      _byteshell_tell "zsh $HISTFILE"
      typeset -g _byteshell_failed=blue
      typeset -ga preexec_functions
      preexec_functions+=(_byteshell_ran)
    fi
    psvar[1]=$BYTESHELL_PROMPT
    PROMPT="%(?.%F{blue}.%F{$_byteshell_failed})%1v%f "
    # Stay last, after any theme that sets the prompt too.
    if [[ $precmd_functions[-1] != _byteshell_prompt ]]; then
      precmd_functions=(${precmd_functions:#_byteshell_prompt} _byteshell_prompt)
      # The new order starts with the next prompt. This runs after the old one, for this prompt.
      zmodload zsh/sched && sched +0 _byteshell_prompt
    fi
  }
  # For the suggestions: what you ran, unless you told zsh not to save it. With a hook of your own
  # that decides this, the app only knows what the file has when it starts.
  _byteshell_ran() {
    emulate -L zsh
    setopt extended_glob
    _byteshell_failed=red
    if [[ -n $HISTFILE && ${SAVEHIST:-0} -gt 0 && -z $functions[zshaddhistory]$zshaddhistory_functions && ( -z $HISTORY_IGNORE || $1 != ${~HISTORY_IGNORE} ) ]]; then
      _byteshell_tell "ran $1"
    fi
  }
  # As a title of the window, with another sign for ";", which would divide it.
  _byteshell_tell() {
    [[ $1 == *[[:cntrl:]]* ]] || print -rn -- $'\e]2;'"$_byteshell_mark${1//;/}"$'\a'
  }
  typeset -ga precmd_functions
  precmd_functions+=(_byteshell_prompt)
  # Your files may put their own list in the place of that one.
  zmodload zsh/sched 2>/dev/null && sched +0 '(( $+_byteshell_failed )) || _byteshell_prompt'
fi

[[ -r ${ZDOTDIR:-$HOME}/.zshenv ]] && source ${ZDOTDIR:-$HOME}/.zshenv
