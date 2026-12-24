// Valid CUE constructs that the pinned grammar must keep.
// pin: field #Service
// pin: field limits
// pin: field web
package pin

#Service: {
	name:  string
	port:  int & >0 & <65536 | *8080
	tags?: [...string]
}

web: #Service & {
	name: "web"
}

limits: {
	max: 3
}
