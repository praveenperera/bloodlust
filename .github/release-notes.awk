# one section supplies both the release gate and the text shown on GitHub
/^## / {
    selected = $0 == "## " version
    if (selected) count++
    next
}
selected {
    if (NF) nonempty = 1
    print
}
END {
    if (count != 1 || !nonempty) {
        print "expected one nonempty changelog section for " version > "/dev/stderr"
        exit 1
    }
}
