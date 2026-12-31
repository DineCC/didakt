// Horizontal content span per page, as fractions of the page width, so the
// reader can scale text to the full window width. Text lines and image
// blocks both count; a full-page image (scan or background) does not when
// text exists. Blocks entirely inside the top or bottom margin band are
// headers, footers or page numbers and are ignored unless nothing remains.
function contentSpan(index) {
    var box = bounds[index];
    var width = box[2] - box[0];
    var height = box[3] - box[1];
    var text = [];
    var images = [];
    pdf.loadPage(index).toStructuredText("preserve-images").walk({
        beginLine: function (bbox) { text.push(bbox); },
        onImageBlock: function (bbox) { images.push(bbox); }
    });

    var usable = text.concat(images.filter(function (bbox) {
        return text.length === 0 ||
            (bbox[2] - bbox[0]) < width * 0.9 || (bbox[3] - bbox[1]) < height * 0.9;
    }));
    var body = usable.filter(function (bbox) {
        return bbox[3] > box[1] + height * 0.06 && bbox[1] < box[3] - height * 0.06;
    });
    var blocks = body.length > 0 ? body : usable;
    if (blocks.length === 0) {
        return null;
    }

    var left = Infinity;
    var right = -Infinity;
    for (var i = 0; i < blocks.length; i++) {
        left = Math.min(left, blocks[i][0]);
        right = Math.max(right, blocks[i][2]);
    }
    left = Math.max(0, Math.min(1, (left - box[0]) / width));
    right = Math.max(0, Math.min(1, (right - box[0]) / width));
    return right - left >= 0.3 ? [left, right] : null;
}

var spans = [];
for (var index = 0; index < count; index++) {
    try {
        spans.push(contentSpan(index));
    } catch (error) {
        // One damaged page must not prevent reading the document.
        spans.push(null);
    }
}
print(JSON.stringify(spans));
