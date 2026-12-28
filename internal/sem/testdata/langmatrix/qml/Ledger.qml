import QtQuick

Item {
    property int total: 0

    function post(amount: int) {
        total += amount
    }

    component Badge: Text {
        required property string label
        text: label
    }
}
