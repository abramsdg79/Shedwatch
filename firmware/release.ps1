# Build a firmware release ZIP, signed with the release key, into
# firmware/dist-release. Prints the command that publishes it; publishes nothing.
# See keys/README.md.
#
# Options:
#   --key PATH           the private release key, kept outside the repository
#   --write-public-key   only write keys/release_public.pem from that key
#
# Uses python; set PYTHON to use another.
$python = if ($env:PYTHON) { $env:PYTHON } else { 'python' }
& $python "$PSScriptRoot\release.py" @args
exit $LASTEXITCODE
