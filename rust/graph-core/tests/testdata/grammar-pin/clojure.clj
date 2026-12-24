;; Valid Clojure constructs that the pinned grammar must keep.
;; pin: class Circle
;; pin: function describe
;; pin: function helper
;; pin: function shout
;; pin: function unless
;; pin: interface Shape
;; pin: variable limit
(ns pin.core
  (:require [clojure.string :as str]))

(defprotocol Shape
  (area [this]))

(defrecord Circle [r]
  Shape
  (area [_] (* 3.14 r r)))

(defn shout
  "Upper-case a string."
  [s]
  (str/upper-case s))

(defn- helper [x] x)

(defmacro unless [c & body] `(if ~c nil (do ~@body)))

(def limit 3)

(defmulti describe :kind)
