const express = require("express");
const app = express();
function home(req, res) { res.send("ok"); }
app.get("/hello", home);
