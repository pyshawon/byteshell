# Written by byteshell, which starts zsh here so it can shorten the prompt.
# Your own zsh files are not changed, and are read as usual.
if [[ -n ${BYTESHELL_ZDOTDIR-} ]]; then
  export ZDOTDIR=$BYTESHELL_ZDOTDIR
else
  unset ZDOTDIR
fi
unset BYTESHELL_ZDOTDIR

if [[ -o interactive ]]; then
  _byteshell_prompt() {
    # Your own options may change how zsh reads the lines below.
    emulate -L zsh
    # Red if the last command failed, but not for what your own files did before the first one.
    if (( ! $+_byteshell_failed )); then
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
  _byteshell_ran() { _byteshell_failed=red }
  typeset -ga precmd_functions
  precmd_functions+=(_byteshell_prompt)
fi

[[ -r ${ZDOTDIR:-$HOME}/.zshenv ]] && source ${ZDOTDIR:-$HOME}/.zshenv
