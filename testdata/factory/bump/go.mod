module example.com/app

go 1.24

require example.com/logfmt v1.4.0 // 한 줄로 적은 것

require (
	golang.org/x/net v0.7.0
	golang.org/x/text v0.3.5
	golang.org/x/text/extra v0.3.5 // indirect
)
