# examples/field-lab: a linear model and a small neural network trained by
# gradient descent in Clorus alone; the page it writes is the one committed,
# and its saved weights give the losses and scores it reports.
cp clorus-field.html committed.html
$CLORUS -q run; echo "exit $?"
cmp -s committed.html clorus-field.html && echo "page as committed" || echo "page differs from the committed one"
python3 -I verify.py; echo "exit $?"
