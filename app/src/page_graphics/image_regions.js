// Report the page bounds and embedded image rectangles so dark-mode
// recoloring can leave figure pixels untouched. Coordinates are in the
// same page space for both, so the caller can normalize image rectangles
// against the bounds.
var pdf = new PDFDocument(scriptArgs[0]);
var page = pdf.loadPage(Number(scriptArgs[1]));
var images = [];
// Without "preserve-images" MuPDF omits image blocks entirely.
page.toStructuredText("preserve-images").walk({
    onImageBlock: function (bbox) {
        images.push(bbox);
    }
});
print(JSON.stringify({ bounds: page.getBounds(), images: images }));
