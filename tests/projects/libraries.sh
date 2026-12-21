# A library with a failing test, and an app that depends on it by path,
# then as a packaged .clip: `clorus test`, `run`, `build` and `pack`.
cd shapes
$CLORUS test; echo "exit $?"
cd ../app
$CLORUS test; echo "exit $?"
$CLORUS run a b; echo; echo "exit $?"
$CLORUS build > /dev/null; ./target/app; echo; echo "exit $?"
cd ../shapes
$CLORUS pack > /dev/null; echo "exit $?"
cd ../app
sed -i.bak 's#path = "../shapes"#path = "../shapes/shapes-0.2.0.clip"#' Clorus.toml
$CLORUS run; echo; echo "exit $?"
