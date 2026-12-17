// Only evaluated after WebKit's allow and deny lists matched the real document.
function matches(glob) {
    const url = location.href;
    let i = 0, j = 0, star = -1, start = 0;
    while (i < url.length) {
        if (glob[j] === "*") {
            star = j++;
            start = i;
        } else if (glob[j] === "?" || glob[j] === url[i]) {
            i++;
            j++;
        } else if (star >= 0) {
            j = star + 1;
            i = ++start;
        } else {
            return false;
        }
    }
    return /^\**$/.test(glob.slice(j));
}
