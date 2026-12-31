// Report embedded metadata for a local PDF import. The path arrives as a
// script argument; print one JSON object on stdout.
var pdf = new PDFDocument(scriptArgs[0]);
var needsPassword = pdf.needsPassword();
function meta(key) {
    if (needsPassword) return "";
    try {
        return pdf.getMetaData(key) || "";
    } catch (error) {
        return "";
    }
}
print(JSON.stringify({
    needsPassword: needsPassword,
    pages: pdf.countPages(),
    title: meta("info:Title"),
    author: meta("info:Author")
}));
